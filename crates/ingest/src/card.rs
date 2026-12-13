//! Camera card detection (`CameraCard`), mirroring `Sources/MirumeIngest/CameraCard.swift`.
//!
//! Detection inspects only the top-level camera layout markers (`DCIM`,
//! `PRIVATE/M4ROOT`, `PRIVATE/AVCHD`, `AVCHD`) strictly read-only through
//! [`SourceFs`] — never scanning the card until the user asks.

use std::path::Path;

use mirume_fsio::volume::{Volume, VolumeEntry, mounted_volumes};
use mirume_fsio::{EntryKind, LocalFs, SourceFs};

/// Top-level folder layouts that identify a camera card or USB camera.
pub const CAMERA_CARD_LAYOUTS: &[&str] = &["DCIM", "PRIVATE/M4ROOT", "PRIVATE/AVCHD", "AVCHD"];

/// A mounted removable/ejectable volume with a camera card directory layout.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CameraCard {
    pub volume: Volume,
    pub name: String,
}

impl CameraCard {
    pub fn id(&self) -> &str {
        &self.volume.id
    }

    pub fn mount_point(&self) -> &Path {
        &self.volume.mount_point
    }

    /// True when volume traits qualify as a camera card (local and either
    /// removable or ejectable — excludes boot disks and network shares).
    pub fn can_be_a_card(is_local: bool, is_removable: bool, is_ejectable: bool) -> bool {
        is_local && (is_removable || is_ejectable)
    }

    /// Checks whether `volume_root` contains one of the standard camera card
    /// top-level folders, strictly read-only via `fs`.
    pub fn has_camera_layout(fs: &dyn SourceFs, volume_root: &Path) -> bool {
        let Ok(top) = fs.list_dir(volume_root) else {
            return false;
        };
        let has_dir = |entries: &[mirume_fsio::Entry], wanted: &str| {
            entries.iter().any(|e| {
                e.kind == EntryKind::Dir
                    && e.name.to_str().is_some_and(|n| n.eq_ignore_ascii_case(wanted))
            })
        };
        if has_dir(&top, "DCIM") || has_dir(&top, "AVCHD") {
            return true;
        }
        if let Some(priv_entry) = top.iter().find(|e| {
            e.kind == EntryKind::Dir && e.name.to_str().is_some_and(|n| n.eq_ignore_ascii_case("PRIVATE"))
        }) && let Ok(sub) = fs.list_dir(&volume_root.join(&priv_entry.name))
            && (has_dir(&sub, "M4ROOT") || has_dir(&sub, "AVCHD"))
        {
            return true;
        }
        false
    }

    /// Evaluates a list of [`VolumeEntry`] snapshots against `fs` to find camera cards.
    pub fn detect_from_volumes(fs: &dyn SourceFs, volumes: &[VolumeEntry]) -> Vec<Self> {
        volumes
            .iter()
            .filter(|v| v.can_be_camera_card() && Self::has_camera_layout(fs, &v.volume.mount_point))
            .map(|v| Self { volume: v.volume.clone(), name: v.name.clone() })
            .collect()
    }

    /// Returns every camera card currently mounted on this system.
    pub fn mounted() -> Vec<Self> {
        let vols = mounted_volumes();
        Self::detect_from_volumes(&LocalFs, &vols)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_dcim_sony_m4root_and_avchd_cards_and_rejects_network_or_boot() {
        let dir = tempfile::tempdir().expect("tempdir");
        let dcim_card = dir.path().join("LUMIX");
        let sony_card = dir.path().join("SONY");
        let avchd_card = dir.path().join("CAM");
        let plain_disk = dir.path().join("BACKUP");
        std::fs::create_dir_all(dcim_card.join("DCIM/100_PANA")).expect("mkdir dcim");
        std::fs::create_dir_all(sony_card.join("PRIVATE/M4ROOT/CLIP")).expect("mkdir m4root");
        std::fs::create_dir_all(avchd_card.join("AVCHD")).expect("mkdir avchd");
        std::fs::create_dir_all(plain_disk.join("Documents")).expect("mkdir plain");

        let make_entry = |id: &str, path: &Path, is_local: bool, is_removable: bool, is_ejectable: bool| VolumeEntry {
            volume: Volume { id: id.into(), mount_point: path.to_path_buf(), is_local, fs_type: "exfat".into() },
            name: id.into(),
            is_removable,
            is_ejectable,
        };

        let entries = vec![
            make_entry("CARD-DCIM", &dcim_card, true, true, false),
            make_entry("CARD-SONY", &sony_card, true, false, true),
            make_entry("CARD-AVCHD", &avchd_card, true, true, true),
            make_entry("PLAIN-USB", &plain_disk, true, true, true),
            // Network volume with DCIM must NEVER count as a card.
            make_entry("NAS-DCIM", &dcim_card, false, true, true),
            // Internal non-removable boot disk with DCIM must NEVER count as a card.
            make_entry("BOOT-DCIM", &dcim_card, true, false, false),
        ];

        let cards = CameraCard::detect_from_volumes(&LocalFs, &entries);
        let ids: Vec<&str> = cards.iter().map(CameraCard::id).collect();
        assert_eq!(ids, vec!["CARD-DCIM", "CARD-SONY", "CARD-AVCHD"]);
    }
}
