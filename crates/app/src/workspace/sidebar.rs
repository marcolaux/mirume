use std::collections::HashMap;
use std::path::PathBuf;

use mirume_db::{AlbumGroupRecord, AlbumRecord, Root, SmartAlbumRecord};
use mirume_session::Item as SessionItem;
use mirume_ui::chrome::{
    AlbumEntry, AlbumGroupEntry, FolderNode, RootEntry, SidebarData, SmartAlbumEntry,
};

use super::filter_sort::split_rel_dir_file;
use super::snapshot::item_camera_label;

#[derive(Default)]
struct FolderBuilder {
    count: usize,
    children: HashMap<String, FolderBuilder>,
}

impl FolderBuilder {
    /// Zero-allocation folder insertion for existing folder segments.
    fn insert_dir_path(&mut self, dir: &str) {
        let mut node = self;
        for seg in dir.split(['/', '\\']) {
            if seg.is_empty() {
                continue;
            }
            if !node.children.contains_key(seg) {
                node.children.insert(seg.to_owned(), FolderBuilder::default());
            }
            let child = node.children.get_mut(seg).expect("just inserted");
            child.count += 1;
            node = child;
        }
    }

    fn finish(self, root_key: i64, prefix: &str) -> Vec<FolderNode> {
        let mut nodes: Vec<FolderNode> = self
            .children
            .into_iter()
            .map(|(name, child)| {
                let rel_prefix = if prefix.is_empty() { name.clone() } else { format!("{prefix}/{name}") };
                let count = child.count;
                let children = child.finish(root_key, &rel_prefix);
                FolderNode { root_key, name, rel_prefix, count, children }
            })
            .collect();
        nodes.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then_with(|| a.name.cmp(&b.name)));
        nodes
    }
}

pub fn build_sidebar_data(
    db_roots: &[Root],
    items: &[SessionItem],
    album_groups: &[AlbumGroupRecord],
    albums: &[AlbumRecord],
    smart_albums: &[SmartAlbumRecord],
    user_tags: &[(String, i64)],
    missing_count: usize,
) -> SidebarData {
    let mut all_count = 0usize;
    let mut binned_count = 0usize;
    let mut binned_bytes = 0u64;
    let mut root_counts: HashMap<i64, usize> = HashMap::new();
    let mut root_trees: HashMap<i64, FolderBuilder> = HashMap::new();
    let mut camera_counts: HashMap<String, usize> = HashMap::new();
    let mut unknown_camera_count = 0usize;

    for it in items {
        if it.is_binned {
            binned_count += 1;
            binned_bytes = binned_bytes.saturating_add(it.size);
            continue;
        }
        all_count += 1;
        *root_counts.entry(it.root_key).or_default() += 1;

        let (dir, _) = split_rel_dir_file(&it.rel_path);
        if !dir.is_empty() {
            root_trees.entry(it.root_key).or_default().insert_dir_path(dir);
        }

        match item_camera_label(it) {
            Some(cam) => *camera_counts.entry(cam).or_default() += 1,
            None => unknown_camera_count += 1,
        }
    }

    let roots = db_roots
        .iter()
        .map(|r| {
            let path = PathBuf::from(&r.path);
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| r.path.clone());
            let folders = root_trees.remove(&r.key).map(|b| b.finish(r.key, "")).unwrap_or_default();
            RootEntry {
                key: r.key,
                name,
                path,
                count: root_counts.get(&r.key).copied().unwrap_or(0),
                folders,
                partial: false,
            }
        })
        .collect();

    let album_group_entries = album_groups
        .iter()
        .map(|g| AlbumGroupEntry { key: g.key, name: g.name.clone(), parent_key: g.parent_key })
        .collect();

    let album_entries = albums
        .iter()
        .map(|a| AlbumEntry {
            key: a.key,
            name: a.name.clone(),
            parent_key: a.parent_key,
            count: a.member_count.max(0) as usize,
        })
        .collect();

    let smart_album_entries = smart_albums
        .iter()
        .map(|s| SmartAlbumEntry { key: s.key, name: s.name.clone(), parent_key: s.parent_key })
        .collect();

    let mut cameras: Vec<(String, usize)> = camera_counts.into_iter().collect();
    cameras.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.to_lowercase().cmp(&b.0.to_lowercase())));

    let tags = user_tags.iter().map(|(n, c)| (n.clone(), (*c).max(0) as usize)).collect();

    SidebarData {
        all_count,
        binned_count,
        binned_bytes,
        os_trash_count: 0,
        os_trash_bytes: 0,
        missing_count,
        roots,
        album_groups: album_group_entries,
        albums: album_entries,
        smart_albums: smart_album_entries,
        cameras,
        unknown_camera_count,
        tags,
    }
}
