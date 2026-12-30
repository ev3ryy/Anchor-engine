use std::sync::Arc;

use cosmic_text::fontdb::{self, Database, Source};
use cosmic_text::{Fallback, FontSystem};
use unicode_script::Script;

use crate::{Error, Result};

pub const ATLAS_PAGE_SIZE: u32 = 2048;
pub const MAX_ATLAS_PAGES: usize = 4;

const INTER_REGULAR: &[u8] = include_bytes!("../../fonts/Inter-Regular.ttf");
const INTER_MEDIUM: &[u8] = include_bytes!("../../fonts/Inter-Medium.ttf");
const INTER_BOLD: &[u8] = include_bytes!("../../fonts/Inter-Bold.ttf");
const JETBRAINS_REGULAR: &[u8] = include_bytes!("../../fonts/JetBrainsMono-Regular.ttf");
const JETBRAINS_BOLD: &[u8] = include_bytes!("../../fonts/JetBrainsMono-Bold.ttf");
const ICON_SOLID: &[u8] = include_bytes!("../../fonts/fa-solid-900.ttf");

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
pub struct FontId(pub u32);

impl FontId {
    pub const SANS: Self = Self(0);
    pub const MONO: Self = Self(1);
    pub const ICON: Self = Self(2);
    pub const DEFAULT: Self = Self::SANS;

    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

impl Default for FontId {
    fn default() -> Self {
        Self::DEFAULT
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum FontWeight {
    #[default]
    Regular,
    Medium,
    Bold,
}

impl FontWeight {
    pub fn cosmic(self) -> cosmic_text::Weight {
        match self {
            Self::Regular => cosmic_text::Weight::NORMAL,
            Self::Medium => cosmic_text::Weight::MEDIUM,
            Self::Bold => cosmic_text::Weight::BOLD,
        }
    }
}

struct StaticBytes(&'static [u8]);

impl AsRef<[u8]> for StaticBytes {
    fn as_ref(&self) -> &[u8] {
        self.0
    }
}

#[derive(Debug)]
struct UiFallback;

impl Fallback for UiFallback {
    fn common_fallback(&self) -> &[&'static str] {
        &["Inter", "JetBrains Mono"]
    }

    fn forbidden_fallback(&self) -> &[&'static str] {
        &[]
    }

    fn script_fallback(&self, _script: Script, _locale: &str) -> &[&'static str] {
        &[]
    }
}

pub(crate) struct FontLibrary {
    system: FontSystem,
    families: Vec<String>,
}

impl FontLibrary {
    pub(crate) fn new() -> Self {
        let mut db = Database::new();
        let regular = load_static(&mut db, INTER_REGULAR);
        let _medium = load_static(&mut db, INTER_MEDIUM);
        let _bold = load_static(&mut db, INTER_BOLD);
        let mono = load_static(&mut db, JETBRAINS_REGULAR);
        let _mono_bold = load_static(&mut db, JETBRAINS_BOLD);
        let icon = load_static(&mut db, ICON_SOLID);

        let sans_family = face_family(&db, regular).unwrap_or_else(|| "Inter".to_string());
        let mono_family = face_family(&db, mono).unwrap_or_else(|| "JetBrains Mono".to_string());
        let icon_family =
            face_family(&db, icon).unwrap_or_else(|| "Font Awesome 6 Free".to_string());

        db.set_sans_serif_family(sans_family.clone());
        db.set_monospace_family(mono_family.clone());
        db.set_cursive_family(sans_family.clone());
        db.set_fantasy_family(sans_family.clone());
        db.set_serif_family(sans_family.clone());

        let system =
            FontSystem::new_with_locale_and_db_and_fallback("en-US".to_string(), db, UiFallback);
        Self {
            system,
            families: vec![sans_family, mono_family, icon_family],
        }
    }

    pub(crate) fn system_mut(&mut self) -> &mut FontSystem {
        &mut self.system
    }

    pub(crate) fn family(&self, font: FontId) -> &str {
        self.families
            .get(font.index())
            .map(String::as_str)
            .unwrap_or(self.families[0].as_str())
    }

    pub(crate) fn add_font_bytes(&mut self, bytes: Vec<u8>) -> Result<FontId> {
        if bytes.is_empty() {
            return Err(Error::Font("font data is empty".into()));
        }
        if bytes.len() > MAX_FONT_BYTES {
            return Err(Error::Font(format!(
                "font data exceeds {MAX_FONT_BYTES} bytes"
            )));
        }
        let source: Arc<dyn AsRef<[u8]> + Send + Sync> = Arc::new(bytes);
        let ids: Vec<fontdb::ID> = self
            .system
            .db_mut()
            .load_font_source(Source::Binary(source))
            .into_iter()
            .collect();
        let Some(&first) = ids.first() else {
            return Err(Error::Font("font parser rejected the data".into()));
        };
        let family = self
            .system
            .db()
            .face(first)
            .and_then(|face| face.families.first())
            .map(|(name, _)| name.clone())
            .ok_or_else(|| Error::Font("font has no family name".into()))?;
        if self.families.len() >= u32::MAX as usize {
            return Err(Error::Font("font id space exhausted".into()));
        }
        self.families.push(family);
        Ok(FontId((self.families.len() - 1) as u32))
    }

    pub(crate) fn font_count(&self) -> usize {
        self.families.len()
    }
}

pub const MAX_FONT_BYTES: usize = 16 * 1024 * 1024;

fn load_static(db: &mut Database, bytes: &'static [u8]) -> Option<fontdb::ID> {
    let source = Source::Binary(Arc::new(StaticBytes(bytes)));
    db.load_font_source(source).into_iter().next()
}

fn face_family(db: &Database, id: Option<fontdb::ID>) -> Option<String> {
    let face = db.face(id?)?;
    face.families.first().map(|(name, _)| name.clone())
}
