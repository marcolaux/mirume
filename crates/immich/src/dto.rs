//! Immich REST API DTOs, ISO-8601 timestamp helpers, and face box matching.
//!
//! Mirrors `Sources/MirumeImmich/ImmichDTOs.swift`.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Deserializer, Serialize};

/// Parses an ISO-8601 / RFC-3339 timestamp (with or without fractional seconds,
/// `Z` or `±HH:MM` / `±HHMM` timezone offset) into Unix epoch seconds (`f64`).
pub fn parse_iso8601_unix_secs(text: &str) -> Option<f64> {
    let s = text.trim();
    if s.len() < 19 {
        return None;
    }
    let b = s.as_bytes();
    if b[4] != b'-' || b[7] != b'-' || (b[10] != b'T' && b[10] != b't' && b[10] != b' ') || b[13] != b':' || b[16] != b':' {
        return None;
    }
    let year: i64 = s.get(0..4)?.parse().ok()?;
    let month: u32 = s.get(5..7)?.parse().ok()?;
    let day: u32 = s.get(8..10)?.parse().ok()?;
    let hour: u32 = s.get(11..13)?.parse().ok()?;
    let minute: u32 = s.get(14..16)?.parse().ok()?;
    let second: u32 = s.get(17..19)?.parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    let mut rest = s.get(19..)?;
    let mut frac = 0.0f64;
    if let Some(after_dot) = rest.strip_prefix('.') {
        let digits_len = after_dot.bytes().take_while(|c| c.is_ascii_digit()).count();
        if digits_len > 0 {
            let frac_str = &after_dot[..digits_len.min(9)];
            let val: u64 = frac_str.parse().ok()?;
            frac = val as f64 / 10f64.powi(frac_str.len() as i32);
        }
        rest = &after_dot[digits_len..];
    }
    let tz_offset_secs: i64 = if rest.is_empty() || rest.eq_ignore_ascii_case("Z") {
        0
    } else {
        let sign: i64 = match rest.as_bytes().first()? {
            b'+' => 1,
            b'-' => -1,
            _ => return None,
        };
        let tz = rest.get(1..)?;
        let (tz_h, tz_m) = if let Some((h, m)) = tz.split_once(':') {
            (h.parse::<i64>().ok()?, m.parse::<i64>().ok()?)
        } else if tz.len() == 4 {
            (tz.get(0..2)?.parse::<i64>().ok()?, tz.get(2..4)?.parse::<i64>().ok()?)
        } else if tz.len() == 2 {
            (tz.parse::<i64>().ok()?, 0)
        } else {
            return None;
        };
        sign * (tz_h * 3600 + tz_m * 60)
    };

    let days = days_from_civil(year, month, day);
    let secs = days * 86_400 + i64::from(hour) * 3600 + i64::from(minute) * 60 + i64::from(second) - tz_offset_secs;
    Some(secs as f64 + frac)
}

/// Formats Unix epoch seconds into ISO-8601 UTC (`YYYY-MM-DDTHH:MM:SS.sssZ`).
pub fn format_iso8601_utc(unix_secs: f64) -> String {
    let clamped = if unix_secs.is_finite() { unix_secs } else { 0.0 };
    let total_ms = (clamped * 1000.0).round() as i64;
    let secs = total_ms.div_euclid(1000);
    let ms = total_ms.rem_euclid(1000) as u32;
    let days = secs.div_euclid(86_400);
    let sod = secs.rem_euclid(86_400) as u32;
    let (year, month, day) = civil_from_days(days);
    let hour = sod / 3600;
    let minute = (sod % 3600) / 60;
    let second = sod % 60;
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{ms:03}Z")
}

/// Howard Hinnant's civil-date to days-since-1970-01-01 conversion.
pub(crate) fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = (y - era * 400) as u64;
    let m = u64::from(month);
    let d = u64::from(day);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

/// Howard Hinnant's days-since-1970-01-01 to civil `(year, month, day)` conversion.
pub(crate) fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    (year, m as u32, d as u32)
}

/// Decodes standard Base64 (with or without `=` padding) for Immich SHA-1 checksums.
pub fn decode_base64(input: &str) -> Option<Vec<u8>> {
    let clean: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if clean.is_empty() {
        return Some(Vec::new());
    }
    let val = |c: u8| -> Option<u8> {
        match c {
            b'A'..=b'Z' => Some(c - b'A'),
            b'a'..=b'z' => Some(c - b'a' + 26),
            b'0'..=b'9' => Some(c - b'0' + 52),
            b'+' | b'-' => Some(62),
            b'/' | b'_' => Some(63),
            _ => None,
        }
    };
    let mut out = Vec::with_capacity(clean.len() * 3 / 4);
    let mut buf: u32 = 0;
    let mut bits: u32 = 0;
    for &b in &clean {
        if b == b'=' {
            break;
        }
        let v = val(b)?;
        buf = (buf << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xFF) as u8);
        }
    }
    Some(out)
}

fn deserialize_flexible_string_opt<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: Deserializer<'de>,
{
    let v = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(match v {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::String(s)) => Some(s),
        Some(serde_json::Value::Number(n)) => Some(n.to_string()),
        Some(other) => Some(other.to_string()),
    })
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImmichServerVersion {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
    #[serde(default)]
    pub prerelease: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImmichAbout {
    pub version: ImmichServerVersion,
    pub version_string: Option<String>,
    pub is_admin: bool,
}

/// `GET /server/features` — `trash_enabled == None` must be treated as disabled.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImmichServerFeatures {
    #[serde(rename = "trash", default)]
    pub trash_enabled: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImmichUserDto {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub email: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImmichExifDto {
    #[serde(default)]
    pub make: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub lens_model: Option<String>,
    #[serde(default)]
    pub time_zone: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub exif_image_width: Option<i64>,
    #[serde(default)]
    pub exif_image_height: Option<i64>,
    #[serde(default)]
    pub iso: Option<i64>,
    #[serde(default)]
    pub rating: Option<i64>,
    #[serde(default)]
    pub f_number: Option<f64>,
    #[serde(default)]
    pub focal_length: Option<f64>,
    #[serde(default, deserialize_with = "deserialize_flexible_string_opt")]
    pub exposure_time: Option<String>,
    #[serde(default)]
    pub date_time_original: Option<String>,
}

impl ImmichExifDto {
    /// Parses shutter strings like `"1/250"` or `"0.5"` into seconds.
    pub fn exposure_time_seconds(&self) -> Option<f64> {
        let text = self.exposure_time.as_deref()?.trim();
        if text.is_empty() {
            return None;
        }
        if let Some((num, den)) = text.split_once('/') {
            let n: f64 = num.trim().parse().ok()?;
            let d: f64 = den.trim().parse().ok()?;
            if d == 0.0 {
                return None;
            }
            return Some(n / d);
        }
        text.parse().ok()
    }

    pub fn date_time_original_unix(&self) -> Option<f64> {
        self.date_time_original.as_deref().and_then(parse_iso8601_unix_secs)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImmichAssetDto {
    pub id: String,
    pub owner_id: String,
    #[serde(default)]
    pub library_id: Option<String>,
    #[serde(rename = "type", default = "default_asset_type")]
    pub asset_type: String,
    pub original_path: String,
    #[serde(default)]
    pub original_file_name: String,
    #[serde(default)]
    pub checksum: String,
    #[serde(default)]
    pub file_created_at: String,
    #[serde(default)]
    pub file_modified_at: String,
    #[serde(default)]
    pub updated_at: String,
    #[serde(default)]
    pub local_date_time: Option<String>,
    #[serde(default)]
    pub is_trashed: bool,
    #[serde(default)]
    pub is_favorite: bool,
    #[serde(rename = "visibility", default)]
    pub raw_visibility: Option<String>,
    #[serde(default)]
    pub is_archived: Option<bool>,
    #[serde(default)]
    pub width: Option<i64>,
    #[serde(default)]
    pub height: Option<i64>,
    #[serde(default)]
    pub exif_info: Option<ImmichExifDto>,
    #[serde(rename = "duration", default, deserialize_with = "deserialize_flexible_string_opt")]
    pub raw_duration: Option<String>,
}

fn default_asset_type() -> String {
    "IMAGE".to_owned()
}

impl ImmichAssetDto {
    pub fn visibility(&self) -> &str {
        if let Some(v) = self.raw_visibility.as_deref() {
            v
        } else if self.is_archived == Some(true) {
            "archive"
        } else {
            "timeline"
        }
    }

    /// Parses `"HH:mm:ss.SSS"` or bare milliseconds into `Option<i64>`.
    pub fn duration_ms(&self) -> Option<i64> {
        let text = self.raw_duration.as_deref()?.trim();
        if text.is_empty() {
            return None;
        }
        if text.contains(':') {
            let parts: Vec<&str> = text.split(':').collect();
            if parts.len() != 3 {
                return None;
            }
            let h: f64 = parts[0].parse().ok()?;
            let m: f64 = parts[1].parse().ok()?;
            let s: f64 = parts[2].parse().ok()?;
            let ms = (((h * 60.0) + m) * 60.0 + s) * 1000.0;
            let ms = ms as i64;
            return (ms > 0).then_some(ms);
        }
        let value: f64 = text.parse().ok()?;
        (value > 0.0).then_some(value as i64)
    }

    pub fn checksum_bytes(&self) -> Option<Vec<u8>> {
        if self.checksum.is_empty() {
            return None;
        }
        decode_base64(&self.checksum)
    }

    pub fn file_created_at_unix(&self) -> f64 {
        parse_iso8601_unix_secs(&self.file_created_at).unwrap_or(0.0)
    }

    pub fn file_modified_at_unix(&self) -> f64 {
        parse_iso8601_unix_secs(&self.file_modified_at).unwrap_or(0.0)
    }

    pub fn updated_at_unix(&self) -> f64 {
        parse_iso8601_unix_secs(&self.updated_at).unwrap_or(0.0)
    }
}

/// Query parameters for `POST /search/metadata`.
#[derive(Clone, Debug, PartialEq)]
pub struct ImmichAssetQuery {
    /// Only assets whose `updatedAt` is at or after this Unix timestamp (delta sync).
    pub updated_at_gte: Option<f64>,
    /// Inclusive `[start, end]` Unix timestamp window for `takenAt`.
    pub taken_at: Option<(f64, f64)>,
    /// Restrict to assets in a specific album.
    pub album_id: Option<String>,
    /// Include trashed assets (needed by delta sync so trashed assets are mirrored).
    pub include_trashed: bool,
    pub with_exif: bool,
    /// Page size, clamped to `1..=1000`.
    pub size: usize,
    /// Continuation cursor / page number from the previous [`ImmichAssetPage`].
    pub cursor: Option<String>,
}

impl Default for ImmichAssetQuery {
    fn default() -> Self {
        Self {
            updated_at_gte: None,
            taken_at: None,
            album_id: None,
            include_trashed: false,
            with_exif: true,
            size: 1000,
            cursor: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ImmichAssetPage {
    pub items: Vec<ImmichAssetDto>,
    pub next_cursor: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImmichPreviewInfo {
    pub content_type: Option<String>,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ImmichAlbumRole {
    Owner,
    Editor,
    Viewer,
}

impl ImmichAlbumRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Owner => "owner",
            Self::Editor => "editor",
            Self::Viewer => "viewer",
        }
    }

    pub fn parse(role: &str) -> Self {
        match role.trim().to_ascii_lowercase().as_str() {
            "owner" => Self::Owner,
            "editor" => Self::Editor,
            _ => Self::Viewer,
        }
    }

    /// Owners and editors may rename and add/remove assets; viewers cannot mutate.
    pub fn can_mutate_contents(self) -> bool {
        matches!(self, Self::Owner | Self::Editor)
    }

    /// Only owners may delete an album.
    pub fn can_delete_album(self) -> bool {
        matches!(self, Self::Owner)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImmichAlbumUserDto {
    pub user: ImmichUserDto,
    pub role: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImmichAlbumDto {
    pub id: String,
    pub album_name: String,
    #[serde(default)]
    pub owner_id: Option<String>,
    #[serde(default)]
    pub owner: Option<ImmichUserDto>,
    #[serde(default)]
    pub album_users: Vec<ImmichAlbumUserDto>,
    #[serde(default)]
    pub asset_count: i64,
    #[serde(default)]
    pub updated_at: String,
    #[serde(default)]
    pub last_modified_asset_timestamp: Option<String>,
    #[serde(default)]
    pub shared: bool,
    #[serde(default)]
    pub assets: Vec<serde_json::Value>,
}

impl ImmichAlbumDto {
    pub fn resolved_owner_id(&self) -> &str {
        if let Some(id) = self.owner_id.as_deref() {
            id
        } else if let Some(owner) = self.owner.as_ref() {
            &owner.id
        } else if let Some(first) = self.album_users.first() {
            &first.user.id
        } else {
            ""
        }
    }

    pub fn resolved_owner_name(&self) -> &str {
        if let Some(owner) = self.owner.as_ref() {
            &owner.name
        } else if let Some(first) = self.album_users.first() {
            &first.user.name
        } else {
            ""
        }
    }

    pub fn role_for_user(&self, user_id: &str) -> ImmichAlbumRole {
        if self.resolved_owner_id() == user_id {
            return ImmichAlbumRole::Owner;
        }
        self.album_users
            .iter()
            .find(|u| u.user.id == user_id)
            .map(|u| ImmichAlbumRole::parse(&u.role))
            .unwrap_or(ImmichAlbumRole::Viewer)
    }

    pub fn updated_at_unix(&self) -> f64 {
        parse_iso8601_unix_secs(&self.updated_at).unwrap_or(0.0)
    }

    pub fn last_modified_asset_unix(&self) -> Option<f64> {
        self.last_modified_asset_timestamp.as_deref().and_then(parse_iso8601_unix_secs)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImmichBulkAssetResultDto {
    pub id: String,
    pub success: bool,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImmichLibraryDto {
    pub id: String,
    pub owner_id: String,
    pub name: String,
    #[serde(default)]
    pub import_paths: Vec<String>,
    #[serde(default)]
    pub exclusion_patterns: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImmichStackDto {
    pub id: String,
    pub primary_asset_id: String,
    pub asset_ids: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawStackMember {
    id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawStackDto {
    id: String,
    primary_asset_id: String,
    #[serde(default)]
    assets: Vec<RawStackMember>,
}

impl<'de> Deserialize<'de> for ImmichStackDto {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = RawStackDto::deserialize(deserializer)?;
        Ok(Self {
            id: raw.id,
            primary_asset_id: raw.primary_asset_id,
            asset_ids: raw.assets.into_iter().map(|m| m.id).collect(),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImmichTagDto {
    pub id: String,
    pub value: String,
    pub name: String,
    #[serde(default)]
    pub parent_id: Option<String>,
    #[serde(default)]
    pub color: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImmichFacePersonDto {
    pub id: String,
    #[serde(default)]
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImmichFaceDto {
    pub id: String,
    pub image_width: i32,
    pub image_height: i32,
    pub bounding_box_x1: i32,
    pub bounding_box_y1: i32,
    pub bounding_box_x2: i32,
    pub bounding_box_y2: i32,
    #[serde(default)]
    pub person: Option<ImmichFacePersonDto>,
}

/// Normalised `[0, 1]` bounding box, top-left origin.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NormalizedFaceBox {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl ImmichFaceDto {
    pub fn normalized_box(&self) -> Option<NormalizedFaceBox> {
        if self.image_width <= 0 || self.image_height <= 0 {
            return None;
        }
        let w = f64::from(self.image_width);
        let h = f64::from(self.image_height);
        Some(NormalizedFaceBox {
            x: f64::from(self.bounding_box_x1.min(self.bounding_box_x2)) / w,
            y: f64::from(self.bounding_box_y1.min(self.bounding_box_y2)) / h,
            width: f64::from((self.bounding_box_x2 - self.bounding_box_x1).abs()) / w,
            height: f64::from((self.bounding_box_y2 - self.bounding_box_y1).abs()) / h,
        })
    }
}

/// Greedy IoU matcher pairing locally detected face boxes with Immich person names.
pub struct ImmichFaceMatcher;

impl ImmichFaceMatcher {
    pub fn names(boxes: &[NormalizedFaceBox], faces: &[ImmichFaceDto], threshold: f64) -> HashMap<usize, String> {
        let mut pairs: Vec<(f64, usize, usize)> = Vec::new();
        for (li, b) in boxes.iter().enumerate() {
            for (ri, face) in faces.iter().enumerate() {
                if let Some(other) = face.normalized_box() {
                    let overlap = Self::iou(*b, other);
                    if overlap >= threshold {
                        pairs.push((overlap, li, ri));
                    }
                }
            }
        }
        pairs.sort_by(|a, b| b.0.total_cmp(&a.0));
        let mut used_local = HashSet::new();
        let mut used_remote = HashSet::new();
        let mut out = HashMap::new();
        for (_, li, ri) in pairs {
            if !used_local.insert(li) || !used_remote.insert(ri) {
                continue;
            }
            if let Some(person) = &faces[ri].person {
                let name = person.name.trim();
                if !name.is_empty() {
                    out.insert(li, name.to_owned());
                }
            }
        }
        out
    }

    pub fn iou(a: NormalizedFaceBox, b: NormalizedFaceBox) -> f64 {
        let x1 = a.x.max(b.x);
        let y1 = a.y.max(b.y);
        let x2 = (a.x + a.width).min(b.x + b.width);
        let y2 = (a.y + a.height).min(b.y + b.height);
        if x2 <= x1 || y2 <= y1 {
            return 0.0;
        }
        let inter = (x2 - x1) * (y2 - y1);
        let union = a.width * a.height + b.width * b.height - inter;
        if union > 0.0 { inter / union } else { 0.0 }
    }
}

/// Metadata mutation payload for `PUT /assets/{id}`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateAssetRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_favorite: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rating: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// Request payload for `POST /sync/delta-sync`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeltaSyncRequest {
    pub updated_after: String,
    #[serde(default)]
    pub user_ids: Vec<String>,
}

/// Response payload for `POST /sync/delta-sync`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeltaSyncResponse {
    #[serde(default)]
    pub upserted: Vec<ImmichAssetDto>,
    #[serde(default)]
    pub deleted: Vec<String>,
    #[serde(default)]
    pub needs_full_sync: bool,
    #[serde(default)]
    pub ack_ids: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso8601_roundtrip_and_offsets() {
        let ts = parse_iso8601_unix_secs("2026-06-15T12:34:56.789Z").expect("valid iso8601");
        assert_eq!(format_iso8601_utc(ts), "2026-06-15T12:34:56.789Z");

        let plus2 = parse_iso8601_unix_secs("2026-06-15T14:34:56.789+02:00").expect("valid tz");
        assert!((ts - plus2).abs() < 1e-3);
    }

    #[test]
    fn base64_and_exposure_time_parsing() {
        assert_eq!(decode_base64("SGVsbG8=").expect("b64"), b"Hello");
        let exif = ImmichExifDto { exposure_time: Some("1/250".into()), ..Default::default() };
        assert!((exif.exposure_time_seconds().expect("shutter") - 0.004).abs() < 1e-9);
    }
}
