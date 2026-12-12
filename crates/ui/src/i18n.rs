//! Localisation with Fluent: English is the base, German is kept alongside
//! (CLAUDE.md, "User-facing strings"). A test checks both files carry the
//! same messages and every command title.

use fluent_bundle::{FluentArgs, FluentBundle, FluentResource, FluentValue};
use unic_langid::LanguageIdentifier;

const EN: &str = include_str!("../locales/en.ftl");
const DE: &str = include_str!("../locales/de.ftl");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Language {
    English,
    German,
}

impl Language {
    /// From the system's preferred languages; English unless German comes first.
    pub fn from_system() -> Self {
        for locale in sys_locale::get_locales() {
            let tag = locale.to_ascii_lowercase();
            if tag.starts_with("de") {
                return Self::German;
            }
            if tag.starts_with("en") {
                return Self::English;
            }
        }
        Self::English
    }
}

pub struct Tr {
    language: Language,
    bundle: FluentBundle<FluentResource>,
    fallback: FluentBundle<FluentResource>,
}

fn bundle(lang: &str, source: &str) -> FluentBundle<FluentResource> {
    let id: LanguageIdentifier = lang.parse().unwrap_or_default();
    let mut bundle = FluentBundle::new(vec![id]);
    // No Unicode isolation marks around arguments: they show as boxes in egui.
    bundle.set_use_isolating(false);
    let resource = FluentResource::try_new(source.to_owned()).unwrap_or_else(|(r, _)| r);
    let _ = bundle.add_resource(resource);
    bundle
}

impl Tr {
    pub fn new(language: Language) -> Self {
        let source = match language {
            Language::English => EN,
            Language::German => DE,
        };
        let tag = match language {
            Language::English => "en",
            Language::German => "de",
        };
        Self { language, bundle: bundle(tag, source), fallback: bundle("en", EN) }
    }

    pub fn language(&self) -> Language {
        self.language
    }

    /// The message, or its id if missing (so a gap is visible, not blank).
    pub fn t(&self, id: &str) -> String {
        self.format(id, None)
    }

    pub fn t_args(&self, id: &str, args: &[(&str, FluentValue<'_>)]) -> String {
        let mut fa = FluentArgs::new();
        for (k, v) in args {
            fa.set(*k, v.clone());
        }
        self.format(id, Some(&fa))
    }

    pub fn count(&self, id: &str, count: usize) -> String {
        self.t_args(id, &[("count", FluentValue::from(count))])
    }

    fn format(&self, id: &str, args: Option<&FluentArgs<'_>>) -> String {
        for b in [&self.bundle, &self.fallback] {
            if let Some(pattern) = b.get_message(id).and_then(|m| m.value()) {
                let mut errors = Vec::new();
                return b.format_pattern(pattern, args, &mut errors).into_owned();
            }
        }
        id.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(source: &str) -> std::collections::BTreeSet<String> {
        source
            .lines()
            .filter(|l| l.chars().next().is_some_and(|c| c.is_ascii_lowercase()))
            .filter_map(|l| l.split_once(" =").map(|(id, _)| id.trim().to_owned()))
            .collect()
    }

    #[test]
    fn both_languages_have_every_message() {
        let (en, de) = (ids(EN), ids(DE));
        assert_eq!(en, de, "en.ftl and de.ftl differ");
        for spec in mirume_core::catalog::ALL {
            assert!(en.contains(spec.title), "no message for {}", spec.title);
        }
        for (lang, src) in [("en", EN), ("de", DE)] {
            let (_, errors) = match FluentResource::try_new(src.to_owned()) {
                Ok(r) => (r, vec![]),
                Err((r, e)) => (r, e),
            };
            assert!(errors.is_empty(), "{lang}: {errors:?}");
        }
    }

    #[test]
    fn plurals_and_args() {
        let en = Tr::new(Language::English);
        assert_eq!(en.count("status-items", 0), "No items");
        assert_eq!(en.count("status-items", 1), "1 item");
        assert_eq!(en.count("status-items", 12), "12 items");
        let de = Tr::new(Language::German);
        assert_eq!(de.count("status-items", 12), "12 Objekte");
        assert_eq!(de.t("cmd-app-quit"), "Mirume beenden");
        assert_eq!(de.t("no-such-message"), "no-such-message");
    }
}
