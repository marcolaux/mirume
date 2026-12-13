//! Smart Album (Smart View) vocabulary and Swift-compatible predicate trees.
//!
//! Mirrors `Sources/MirumeCore/SmartAlbum.swift` and `ColorLabel.swift`:
//! 14 query fields, 12 operators, recursive `All`/`Any` boolean groups, and
//! serde that reads both Swift `Codable` externally-tagged JSON (with `_0`
//! single-value wrappers) and clean Rust JSON.

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value as JsonValue};

/// Seconds between Unix epoch (1970-01-01) and Apple Core Foundation reference
/// date (2001-01-01), used by Swift's default `JSONEncoder` for `Date`.
pub const APPLE_EPOCH_OFFSET: f64 = 978_307_200.0;

/// Canonical color label interoperable with Lightroom (`xmp:Label`) and
/// Capture One (`ZCOLOR_TAG_INDEX`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ColorLabel {
    #[serde(alias = "red", alias = "RED")]
    Red,
    #[serde(alias = "orange", alias = "ORANGE")]
    Orange,
    #[serde(alias = "yellow", alias = "YELLOW")]
    Yellow,
    #[serde(alias = "green", alias = "GREEN")]
    Green,
    #[serde(alias = "blue", alias = "BLUE")]
    Blue,
    #[serde(alias = "purple", alias = "PURPLE")]
    Purple,
    #[serde(alias = "pink", alias = "PINK")]
    Pink,
}

impl ColorLabel {
    pub const ALL: [Self; 7] = [
        Self::Red,
        Self::Orange,
        Self::Yellow,
        Self::Green,
        Self::Blue,
        Self::Purple,
        Self::Pink,
    ];

    /// Canonical English Adobe XMP `xmp:Label` name.
    pub const fn xmp_name(self) -> &'static str {
        match self {
            Self::Red => "Red",
            Self::Orange => "Orange",
            Self::Yellow => "Yellow",
            Self::Green => "Green",
            Self::Blue => "Blue",
            Self::Purple => "Purple",
            Self::Pink => "Pink",
        }
    }

    /// Capture One `ZVARIANTMETADATA.ZCOLOR_TAG_INDEX` value (`1..=7`).
    pub const fn capture_one_index(self) -> i32 {
        match self {
            Self::Red => 1,
            Self::Orange => 2,
            Self::Yellow => 3,
            Self::Green => 4,
            Self::Blue => 5,
            Self::Pink => 6,
            Self::Purple => 7,
        }
    }

    /// Maps Capture One's `ZCOLOR_TAG_INDEX` (`1..=7`; `0` means none).
    pub const fn from_capture_one_index(idx: i32) -> Option<Self> {
        match idx {
            1 => Some(Self::Red),
            2 => Some(Self::Orange),
            3 => Some(Self::Yellow),
            4 => Some(Self::Green),
            5 => Some(Self::Blue),
            6 => Some(Self::Pink),
            7 => Some(Self::Purple),
            _ => None,
        }
    }

    /// Parses an `xmp:Label` written by Lightroom, Bridge, or Capture One
    /// (English/German defaults + Bridge review-set names).
    pub fn from_xmp_label(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        match trimmed.to_lowercase().as_str() {
            "red" | "rot" | "select" => Some(Self::Red),
            "orange" => Some(Self::Orange),
            "yellow" | "gelb" | "second" => Some(Self::Yellow),
            "green" | "grün" | "gruen" | "approved" => Some(Self::Green),
            "blue" | "blau" | "review" => Some(Self::Blue),
            "purple" | "lila" | "violett" | "violet" | "to do" => Some(Self::Purple),
            "pink" | "rosa" | "magenta" => Some(Self::Pink),
            _ => None,
        }
    }
}

/// Boolean combinator for a [`SmartAlbumPredicate::Group`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MatchKind {
    All,
    Any,
}

/// Recursive boolean tree of filter conditions for a Smart Album.
#[derive(Clone, Debug, PartialEq)]
pub enum SmartAlbumPredicate {
    Group { match_kind: MatchKind, children: Vec<SmartAlbumPredicate> },
    Rule(SmartAlbumRule),
}

impl SmartAlbumPredicate {
    /// Convenience factory for a flat `AND` group of rules.
    pub fn all(rules: impl IntoIterator<Item = SmartAlbumRule>) -> Self {
        Self::Group {
            match_kind: MatchKind::All,
            children: rules.into_iter().map(Self::Rule).collect(),
        }
    }

    /// Convenience factory for a flat `OR` group of rules.
    pub fn any(rules: impl IntoIterator<Item = SmartAlbumRule>) -> Self {
        Self::Group {
            match_kind: MatchKind::Any,
            children: rules.into_iter().map(Self::Rule).collect(),
        }
    }

    /// True when the predicate contains no concrete rules.
    pub fn is_empty(&self) -> bool {
        match self {
            Self::Rule(_) => false,
            Self::Group { children, .. } => children.iter().all(Self::is_empty),
        }
    }
}

impl Serialize for SmartAlbumPredicate {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        // Emit Swift-Codable-compatible JSON so upgraded and shared libraries
        // interoperate directly with Swift Mirume.
        match self {
            Self::Group { match_kind, children } => {
                let mut inner = Map::new();
                inner.insert(
                    "match".to_owned(),
                    serde_json::to_value(match_kind).map_err(serde::ser::Error::custom)?,
                );
                inner.insert(
                    "children".to_owned(),
                    serde_json::to_value(children).map_err(serde::ser::Error::custom)?,
                );
                let mut outer = Map::new();
                outer.insert("group".to_owned(), JsonValue::Object(inner));
                JsonValue::Object(outer).serialize(serializer)
            }
            Self::Rule(rule) => {
                let mut inner = Map::new();
                inner.insert("_0".to_owned(), serde_json::to_value(rule).map_err(serde::ser::Error::custom)?);
                let mut outer = Map::new();
                outer.insert("rule".to_owned(), JsonValue::Object(inner));
                JsonValue::Object(outer).serialize(serializer)
            }
        }
    }
}

impl<'de> Deserialize<'de> for SmartAlbumPredicate {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let val = JsonValue::deserialize(deserializer)?;
        let Some(obj) = val.as_object() else {
            return Err(serde::de::Error::custom("expected JSON object for SmartAlbumPredicate"));
        };
        if let Some(group) = obj.get("group") {
            let Some(g) = group.as_object() else {
                return Err(serde::de::Error::custom("expected object for group"));
            };
            let match_val = g
                .get("match")
                .or_else(|| g.get("match_kind"))
                .or_else(|| g.get("matchKind"))
                .ok_or_else(|| serde::de::Error::missing_field("match"))?;
            let match_kind: MatchKind =
                serde_json::from_value(match_val.clone()).map_err(serde::de::Error::custom)?;
            let children_val = g.get("children").cloned().unwrap_or_else(|| JsonValue::Array(Vec::new()));
            let children: Vec<SmartAlbumPredicate> =
                serde_json::from_value(children_val).map_err(serde::de::Error::custom)?;
            return Ok(Self::Group { match_kind, children });
        }
        if let Some(rule_val) = obj.get("rule") {
            let inner = rule_val.as_object().and_then(|m| m.get("_0")).unwrap_or(rule_val);
            let rule: SmartAlbumRule = serde_json::from_value(inner.clone()).map_err(serde::de::Error::custom)?;
            return Ok(Self::Rule(rule));
        }
        Err(serde::de::Error::custom("SmartAlbumPredicate must contain 'group' or 'rule'"))
    }
}

/// The 14 filterable fields in a [`SmartAlbumRule`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SmartAlbumField {
    Tag,
    Rating,
    ColorLabel,
    MediaKind,
    FileExtension,
    Filename,
    CameraModel,
    LensModel,
    CaptureDate,
    Iso,
    FNumber,
    #[serde(rename = "focalLengthMM", alias = "focalLengthMm")]
    FocalLengthMm,
    IsEdited,
    AnyText,
}

impl SmartAlbumField {
    pub const ALL: [Self; 14] = [
        Self::Tag,
        Self::Rating,
        Self::ColorLabel,
        Self::MediaKind,
        Self::FileExtension,
        Self::Filename,
        Self::CameraModel,
        Self::LensModel,
        Self::CaptureDate,
        Self::Iso,
        Self::FNumber,
        Self::FocalLengthMm,
        Self::IsEdited,
        Self::AnyText,
    ];
}

/// The 12 comparison operators in a [`SmartAlbumRule`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SmartAlbumOperator {
    Equals,
    NotEquals,
    Contains,
    NotContains,
    StartsWith,
    GreaterThan,
    GreaterThanOrEqual,
    LessThan,
    LessThanOrEqual,
    IsEmpty,
    IsNotEmpty,
    InLastDays,
}

impl SmartAlbumOperator {
    pub const ALL: [Self; 12] = [
        Self::Equals,
        Self::NotEquals,
        Self::Contains,
        Self::NotContains,
        Self::StartsWith,
        Self::GreaterThan,
        Self::GreaterThanOrEqual,
        Self::LessThan,
        Self::LessThanOrEqual,
        Self::IsEmpty,
        Self::IsNotEmpty,
        Self::InLastDays,
    ];
}

/// Typed value held by a [`SmartAlbumRule`].
///
/// `Date(f64)` stores **Unix epoch seconds** (consistent with all timestamps in
/// `mirume-core` and `mirume-db`). Swift Codable `{"date":{"_0": <ref_secs>}}`
/// values are converted transparently on deserialize and emitted in Swift
/// reference-date seconds on serialize so Swift Mirume reads Rust-written rows
/// with identical timestamps.
#[derive(Clone, Debug, PartialEq)]
pub enum SmartAlbumValue {
    Text(String),
    Int(i64),
    Double(f64),
    Bool(bool),
    /// Seconds since 1970-01-01 UTC.
    Date(f64),
    None,
}

impl SmartAlbumValue {
    pub fn text_value(&self) -> String {
        match self {
            Self::Text(s) => s.clone(),
            Self::Int(i) => i.to_string(),
            Self::Double(d) => d.to_string(),
            Self::Bool(b) => if *b { "true" } else { "false" }.to_owned(),
            Self::Date(ts) => format_iso8601_utc(*ts),
            Self::None => String::new(),
        }
    }
}

impl Serialize for SmartAlbumValue {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut outer = Map::new();
        match self {
            Self::Text(s) => {
                let mut inner = Map::new();
                inner.insert("_0".to_owned(), JsonValue::String(s.clone()));
                outer.insert("text".to_owned(), JsonValue::Object(inner));
            }
            Self::Int(i) => {
                let mut inner = Map::new();
                inner.insert("_0".to_owned(), JsonValue::from(*i));
                outer.insert("int".to_owned(), JsonValue::Object(inner));
            }
            Self::Double(d) => {
                let mut inner = Map::new();
                inner.insert("_0".to_owned(), JsonValue::from(*d));
                outer.insert("double".to_owned(), JsonValue::Object(inner));
            }
            Self::Bool(b) => {
                let mut inner = Map::new();
                inner.insert("_0".to_owned(), JsonValue::Bool(*b));
                outer.insert("bool".to_owned(), JsonValue::Object(inner));
            }
            Self::Date(unix_secs) => {
                // Swift Codable encodes Date as seconds since 2001-01-01 UTC.
                let mut inner = Map::new();
                inner.insert("_0".to_owned(), JsonValue::from(*unix_secs - APPLE_EPOCH_OFFSET));
                outer.insert("date".to_owned(), JsonValue::Object(inner));
            }
            Self::None => {
                outer.insert("none".to_owned(), JsonValue::Object(Map::new()));
            }
        }
        JsonValue::Object(outer).serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for SmartAlbumValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let val = JsonValue::deserialize(deserializer)?;
        if val.is_null() {
            return Ok(Self::None);
        }
        if let Some(s) = val.as_str() {
            if s.eq_ignore_ascii_case("none") {
                return Ok(Self::None);
            }
            return Ok(Self::Text(s.to_owned()));
        }
        let Some(obj) = val.as_object() else {
            return Err(serde::de::Error::custom("expected JSON object for SmartAlbumValue"));
        };
        if let Some(v) = obj.get("text") {
            let inner = unwrap_swift_tuple(v);
            let s = inner
                .as_str()
                .ok_or_else(|| serde::de::Error::custom("expected string for text value"))?;
            return Ok(Self::Text(s.to_owned()));
        }
        if let Some(v) = obj.get("int") {
            let inner = unwrap_swift_tuple(v);
            let n = inner
                .as_i64()
                .or_else(|| inner.as_f64().map(|f| f.round() as i64))
                .ok_or_else(|| serde::de::Error::custom("expected integer for int value"))?;
            return Ok(Self::Int(n));
        }
        if let Some(v) = obj.get("double") {
            let inner = unwrap_swift_tuple(v);
            let n = inner
                .as_f64()
                .ok_or_else(|| serde::de::Error::custom("expected float for double value"))?;
            return Ok(Self::Double(n));
        }
        if let Some(v) = obj.get("bool") {
            let inner = unwrap_swift_tuple(v);
            let b = inner
                .as_bool()
                .ok_or_else(|| serde::de::Error::custom("expected bool for bool value"))?;
            return Ok(Self::Bool(b));
        }
        if let Some(v) = obj.get("date") {
            // Swift Codable wraps `{"_0": <seconds since 2001-01-01>}`;
            // clean Rust JSON passes `{"date": <unix seconds>}` or `{"date": "<ISO-8601>"}`.
            let is_swift_wrapped = v.as_object().is_some_and(|m| m.contains_key("_0"));
            let inner = unwrap_swift_tuple(v);
            if let Some(s) = inner.as_str() {
                let ts = parse_iso8601_utc(s)
                    .ok_or_else(|| serde::de::Error::custom(format!("invalid ISO-8601 date: {s}")))?;
                return Ok(Self::Date(ts));
            }
            if let Some(n) = inner.as_f64() {
                let unix = if is_swift_wrapped { n + APPLE_EPOCH_OFFSET } else { n };
                return Ok(Self::Date(unix));
            }
            return Err(serde::de::Error::custom("expected timestamp or ISO-8601 string for date value"));
        }
        if obj.contains_key("none") {
            return Ok(Self::None);
        }
        Err(serde::de::Error::custom("unknown SmartAlbumValue variant"))
    }
}

fn unwrap_swift_tuple(v: &JsonValue) -> &JsonValue {
    v.as_object().and_then(|m| m.get("_0")).unwrap_or(v)
}

/// One leaf condition inside a [`SmartAlbumPredicate`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SmartAlbumRule {
    #[serde(default = "new_rule_id")]
    pub id: String,
    pub field: SmartAlbumField,
    pub op: SmartAlbumOperator,
    #[serde(default = "default_value")]
    pub value: SmartAlbumValue,
}

fn new_rule_id() -> String {
    uuid::Uuid::new_v4()
        .hyphenated()
        .encode_upper(&mut uuid::Uuid::encode_buffer())
        .to_owned()
}

fn default_value() -> SmartAlbumValue {
    SmartAlbumValue::None
}

impl SmartAlbumRule {
    pub fn new(field: SmartAlbumField, op: SmartAlbumOperator, value: SmartAlbumValue) -> Self {
        Self { id: new_rule_id(), field, op, value }
    }

    /// Default operators appropriate for each field (mirrors Swift's rule editor).
    pub fn supported_operators(field: SmartAlbumField) -> &'static [SmartAlbumOperator] {
        use SmartAlbumOperator::*;
        match field {
            SmartAlbumField::Tag => &[Equals, NotEquals, Contains, NotContains, IsEmpty, IsNotEmpty],
            SmartAlbumField::Rating => &[Equals, NotEquals, GreaterThanOrEqual, LessThanOrEqual, GreaterThan, LessThan],
            SmartAlbumField::ColorLabel => &[Equals, NotEquals, IsEmpty, IsNotEmpty],
            SmartAlbumField::MediaKind => &[Equals, NotEquals],
            SmartAlbumField::FileExtension => &[Equals, NotEquals, Contains, NotContains],
            SmartAlbumField::Filename
            | SmartAlbumField::CameraModel
            | SmartAlbumField::LensModel
            | SmartAlbumField::AnyText => &[Contains, NotContains, Equals, NotEquals, StartsWith],
            SmartAlbumField::CaptureDate => &[GreaterThanOrEqual, LessThanOrEqual, InLastDays],
            SmartAlbumField::Iso | SmartAlbumField::FNumber | SmartAlbumField::FocalLengthMm => {
                &[Equals, GreaterThanOrEqual, LessThanOrEqual, GreaterThan, LessThan]
            }
            SmartAlbumField::IsEdited => &[Equals],
        }
    }
}

/// Parses an ISO-8601 timestamp (`YYYY-MM-DD`, `YYYY-MM-DDTHH:MM:SSZ`, or
/// `YYYY-MM-DDTHH:MM:SS±HH:MM`) into Unix epoch seconds.
pub fn parse_iso8601_utc(raw: &str) -> Option<f64> {
    let s = raw.trim();
    let b = s.as_bytes();
    if b.len() < 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let y: i64 = s.get(0..4)?.parse().ok()?;
    let mo: i64 = s.get(5..7)?.parse().ok()?;
    let d: i64 = s.get(8..10)?.parse().ok()?;
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) {
        return None;
    }
    let base_days = days_from_civil(y, mo, d) * 86_400;
    if b.len() == 10 {
        return Some(base_days as f64);
    }
    if !matches!(b[10], b'T' | b't' | b' ') || b.len() < 19 || b[13] != b':' || b[16] != b':' {
        return None;
    }
    let h: i64 = s.get(11..13)?.parse().ok()?;
    let mi: i64 = s.get(14..16)?.parse().ok()?;
    let sec: i64 = s.get(17..19)?.parse().ok()?;
    if h > 23 || mi > 59 || sec > 60 {
        return None;
    }
    let mut rest = &s[19..];
    let mut frac = 0.0f64;
    if let Some(after_dot) = rest.strip_prefix('.') {
        let digits_len = after_dot.bytes().take_while(u8::is_ascii_digit).count();
        if digits_len > 0 {
            let frac_str = format!("0.{}", &after_dot[..digits_len]);
            frac = frac_str.parse::<f64>().unwrap_or(0.0);
            rest = &after_dot[digits_len..];
        }
    }
    let tz_offset: i64 = if rest.is_empty() || rest == "Z" || rest == "z" {
        0
    } else {
        let rb = rest.as_bytes();
        let sign = match *rb.first()? {
            b'+' => 1,
            b'-' => -1,
            _ => return None,
        };
        let (th, tm) = if rb.len() >= 6 && rb[3] == b':' {
            (rest.get(1..3)?.parse::<i64>().ok()?, rest.get(4..6)?.parse::<i64>().ok()?)
        } else if rb.len() >= 5 {
            (rest.get(1..3)?.parse::<i64>().ok()?, rest.get(3..5)?.parse::<i64>().ok()?)
        } else {
            return None;
        };
        sign * (th * 3600 + tm * 60)
    };
    Some((base_days + h * 3600 + mi * 60 + sec - tz_offset) as f64 + frac)
}

/// Formats Unix epoch seconds as `YYYY-MM-DDTHH:MM:SSZ`.
pub fn format_iso8601_utc(unix_secs: f64) -> String {
    let whole = unix_secs.floor() as i64;
    let days = whole.div_euclid(86_400);
    let rem = whole.rem_euclid(86_400);
    let h = rem / 3600;
    let mi = (rem % 3600) / 60;
    let sec = rem % 60;
    let (y, mo, d) = civil_from_days(days);
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{sec:02}Z")
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m as i64, d as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_swift_codable_and_rust_json_predicates() {
        // Exact JSON emitted by Swift's JSONEncoder for SmartAlbumPredicate.
        let swift_json = r#"{
            "group": {
                "match": "all",
                "children": [
                    {
                        "rule": {
                            "_0": {
                                "id": "11111111-2222-3333-4444-555555555555",
                                "field": "rating",
                                "op": "greaterThanOrEqual",
                                "value": { "int": { "_0": 4 } }
                            }
                        }
                    },
                    {
                        "rule": {
                            "_0": {
                                "id": "22222222-2222-3333-4444-555555555555",
                                "field": "captureDate",
                                "op": "greaterThanOrEqual",
                                "value": { "date": { "_0": 738936000.0 } }
                            }
                        }
                    },
                    {
                        "rule": {
                            "_0": {
                                "id": "33333333-2222-3333-4444-555555555555",
                                "field": "tag",
                                "op": "isNotEmpty",
                                "value": { "none": {} }
                            }
                        }
                    }
                ]
            }
        }"#;

        let parsed: SmartAlbumPredicate = serde_json::from_str(swift_json).expect("swift json");
        let SmartAlbumPredicate::Group { match_kind, children } = &parsed else {
            panic!("expected group");
        };
        assert_eq!(*match_kind, MatchKind::All);
        assert_eq!(children.len(), 3);
        assert_eq!(
            children[1],
            SmartAlbumPredicate::Rule(SmartAlbumRule {
                id: "22222222-2222-3333-4444-555555555555".into(),
                field: SmartAlbumField::CaptureDate,
                op: SmartAlbumOperator::GreaterThanOrEqual,
                value: SmartAlbumValue::Date(738_936_000.0 + APPLE_EPOCH_OFFSET),
            })
        );

        // Round-trip back through Serialize + Deserialize.
        let encoded = serde_json::to_string(&parsed).expect("encode");
        let reparsed: SmartAlbumPredicate = serde_json::from_str(&encoded).expect("reparse");
        assert_eq!(reparsed, parsed);

        // Clean Rust-style JSON without `_0` wrappers also parses cleanly.
        let clean_json = r#"{
            "group": {
                "match": "any",
                "children": [
                    { "rule": { "field": "focalLengthMM", "op": "greaterThan", "value": { "double": 50.0 } } },
                    { "rule": { "field": "isEdited", "op": "equals", "value": { "bool": true } } },
                    { "rule": { "field": "captureDate", "op": "greaterThanOrEqual", "value": { "date": "2024-06-01T12:00:00Z" } } }
                ]
            }
        }"#;
        let clean: SmartAlbumPredicate = serde_json::from_str(clean_json).expect("clean json");
        assert!(!clean.is_empty());
        assert_eq!(SmartAlbumField::ALL.len(), 14);
        assert_eq!(SmartAlbumOperator::ALL.len(), 12);
    }

    #[test]
    fn color_label_parses_xmp_and_capture_one() {
        assert_eq!(ColorLabel::ALL.len(), 7);
        assert_eq!(ColorLabel::from_xmp_label("Grün"), Some(ColorLabel::Green));
        assert_eq!(ColorLabel::from_xmp_label("Review"), Some(ColorLabel::Blue));
        assert_eq!(ColorLabel::from_xmp_label("pink"), Some(ColorLabel::Pink));
        assert_eq!(ColorLabel::from_xmp_label("Rosa"), Some(ColorLabel::Pink));
        assert_eq!(ColorLabel::from_xmp_label("Magenta"), Some(ColorLabel::Pink));
        assert_eq!(ColorLabel::Pink.xmp_name(), "Pink");
        assert_eq!(ColorLabel::Pink.capture_one_index(), 6);
        assert_eq!(ColorLabel::from_capture_one_index(1), Some(ColorLabel::Red));
        assert_eq!(ColorLabel::from_capture_one_index(6), Some(ColorLabel::Pink));
        assert_eq!(ColorLabel::from_capture_one_index(0), None);
        let decoded: ColorLabel = serde_json::from_str("\"pink\"").expect("lowercase pink");
        assert_eq!(decoded, ColorLabel::Pink);
        assert_eq!(serde_json::to_string(&ColorLabel::Pink).expect("ser"), "\"Pink\"");
    }
}
