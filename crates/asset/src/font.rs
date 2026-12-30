use std::cmp::Ordering;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::Error;
use scene::AssetId;

const COOK_REVISION: &str = "fnt1-v1";
const MAGIC: &[u8; 4] = b"FNT1";
const FORMAT_VERSION: u32 = 1;
pub const MAX_FONT_BYTES: usize = 16 * 1024 * 1024;
const MAX_SIDECAR_BYTES: u64 = 64 * 1024;
const MAX_NAME_BYTES: usize = 512;
const MAX_COVERAGE_RANGES: usize = 4096;
const MAX_COVERAGE_CODEPOINTS: usize = 131_072;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CookedFont {
    pub id: AssetId,
    pub font: PathBuf,
    pub rebuilt: bool,
    pub metadata: FontMetadata,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CookedFontData {
    pub metadata: FontMetadata,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct FontImportSettings {
    pub guid: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FontMetadata {
    pub family: String,
    pub style: String,
    pub weight: u16,
    pub italic: bool,
    pub monospaced: bool,
    pub glyph_count: u32,
    /// Sorted inclusive Unicode code point ranges covered by the font's Unicode cmap.
    pub coverage: Vec<(u32, u32)>,
}

impl FontMetadata {
    pub fn has_codepoint(&self, character: char) -> bool {
        let codepoint = u32::from(character);
        self.coverage
            .binary_search_by(|&(start, end)| {
                if codepoint < start {
                    Ordering::Greater
                } else if codepoint > end {
                    Ordering::Less
                } else {
                    Ordering::Equal
                }
            })
            .is_ok()
    }
}

pub fn is_font_path(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            extension.eq_ignore_ascii_case("ttf") || extension.eq_ignore_ascii_case("otf")
        })
}

fn check_source_kind(source: &Path) -> Result<(), Error> {
    if is_font_path(source) {
        Ok(())
    } else {
        Err(Error::Font(format!(
            "unsupported font source {}: expected .ttf or .otf",
            source.display()
        )))
    }
}

pub fn import_path(source: &Path) -> PathBuf {
    let name = source
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("font");
    source.with_file_name(format!("{name}.import.ron"))
}

pub fn parse_import_settings(text: &str) -> Result<FontImportSettings, Error> {
    ron::Options::default()
        .with_default_extension(ron::extensions::Extensions::IMPLICIT_SOME)
        .from_str(text)
        .map_err(|err| Error::Font(err.to_string()))
}

pub fn format_import_settings(settings: &FontImportSettings) -> Result<String, Error> {
    ron::ser::to_string_pretty(settings, ron::ser::PrettyConfig::default())
        .map_err(|err| Error::Font(err.to_string()))
}

pub fn read_import_settings(source: &Path) -> Result<Option<FontImportSettings>, Error> {
    let path = import_path(source);
    let metadata = match fs::metadata(&path) {
        Ok(metadata) => metadata,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(Error::Font(format!("{}: {err}", path.display()))),
    };
    if metadata.len() > MAX_SIDECAR_BYTES {
        return Err(Error::Font(format!(
            "{}: sidecar exceeds {MAX_SIDECAR_BYTES} bytes",
            path.display()
        )));
    }
    let bytes = fs::read(&path).map_err(|err| Error::Font(format!("{}: {err}", path.display())))?;
    let text = std::str::from_utf8(&bytes)
        .map_err(|err| Error::Font(format!("{}: {err}", path.display())))?;
    parse_import_settings(text).map(Some)
}

pub fn write_import_settings(source: &Path, settings: &FontImportSettings) -> Result<(), Error> {
    let path = import_path(source);
    let text = format_import_settings(settings)?;
    crate::write_atomic(&path, text.as_bytes()).map_err(|err| Error::Font(err.to_string()))
}

/// Returns sidecar settings, writing a default sidecar when the source has none.
pub fn ensure_import_settings(source: &Path) -> Result<FontImportSettings, Error> {
    check_source_kind(source)?;
    if let Some(settings) = read_import_settings(source)? {
        return Ok(settings);
    }
    let settings = FontImportSettings {
        guid: crate::fresh_guid(),
    };
    write_import_settings(source, &settings)?;
    Ok(settings)
}

/// Writes an import sidecar when the source has none, then cooks it.
pub fn prepare_font(source: &Path) -> Result<CookedFont, Error> {
    ensure_import_settings(source)?;
    ensure_cooked(source)
}

/// Parses and validates `.ttf`/`.otf`, then writes `<guid>.font` when it is missing or stale.
pub fn ensure_cooked(source: &Path) -> Result<CookedFont, Error> {
    let _frame = profile::frame!("cook");
    check_source_kind(source)?;
    let settings = read_import_settings(source)?
        .ok_or_else(|| Error::Font(format!("missing import settings for {}", source.display())))?;
    let id = AssetId::parse(&settings.guid).ok_or_else(|| Error::Guid(settings.guid.clone()))?;
    let directory = source
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("cooked");
    let stem = id.canonical();
    let font_path = directory.join(format!("{stem}.font"));
    let revision = directory.join(format!("{stem}.rev"));
    let inputs = [source.to_path_buf(), import_path(source)];
    let rebuilt = stale(&font_path, &inputs)? || revision_stale(&revision)?;
    let metadata = if rebuilt {
        profile::message(&source.display().to_string());
        let bytes = read_source_limited(source)?;
        let metadata = validate_font_bytes(&bytes)?;
        let encoded = encode_cooked(&metadata, &bytes)?;
        fs::create_dir_all(&directory).map_err(|err| Error::Font(err.to_string()))?;
        crate::write_atomic(&font_path, &encoded)
            .map_err(|err| Error::Font(format!("{}: {err}", font_path.display())))?;
        crate::write_atomic(&revision, COOK_REVISION.as_bytes())
            .map_err(|err| Error::Font(err.to_string()))?;
        metadata
    } else {
        load_cooked(&font_path)?.metadata
    };
    Ok(CookedFont {
        id,
        font: font_path,
        rebuilt,
        metadata,
    })
}

pub fn load_cooked(path: &Path) -> Result<CookedFontData, Error> {
    let bytes = fs::read(path).map_err(|err| Error::Font(format!("{}: {err}", path.display())))?;
    decode_cooked(&bytes)
}

pub fn validate_font_bytes(bytes: &[u8]) -> Result<FontMetadata, Error> {
    if bytes.is_empty() {
        return Err(Error::Font("font data is empty".into()));
    }
    if bytes.len() > MAX_FONT_BYTES {
        return Err(Error::Font(format!(
            "font data exceeds {MAX_FONT_BYTES} bytes"
        )));
    }
    let face = ttf_parser::Face::parse(bytes, 0)
        .map_err(|err| Error::Font(format!("invalid font data: {err}")))?;
    for record in face.raw_face().table_records {
        let offset = record.offset as usize;
        let length = record.length as usize;
        let end = offset
            .checked_add(length)
            .ok_or_else(|| Error::Font("font table range overflows".into()))?;
        if end > bytes.len() {
            return Err(Error::Font(
                "font table extends past the end of the file".into(),
            ));
        }
    }
    let family = face_name(&face, ttf_parser::name_id::TYPOGRAPHIC_FAMILY)
        .or_else(|| face_name(&face, ttf_parser::name_id::FAMILY))
        .ok_or_else(|| Error::Font("font has no family name".into()))?;
    let style = face_name(&face, ttf_parser::name_id::TYPOGRAPHIC_SUBFAMILY)
        .or_else(|| face_name(&face, ttf_parser::name_id::SUBFAMILY))
        .unwrap_or_else(|| "Regular".to_string());
    let weight = face
        .tables()
        .os2
        .map(|table| table.weight().to_number())
        .unwrap_or(400);
    let italic = face.is_italic() || face.is_oblique();
    let monospaced = face.is_monospaced();
    let glyph_count = u32::from(face.number_of_glyphs());

    let mut codepoints: Vec<u32> = Vec::new();
    if let Some(cmap) = face.tables().cmap {
        for subtable in cmap.subtables {
            if !subtable.is_unicode() {
                continue;
            }
            subtable.codepoints(|codepoint| {
                if codepoint <= 0x10_FFFF && codepoints.len() < MAX_COVERAGE_CODEPOINTS {
                    codepoints.push(codepoint);
                }
            });
        }
    }
    codepoints.sort_unstable();
    codepoints.dedup();
    let coverage = compress_ranges(&codepoints, MAX_COVERAGE_RANGES);

    Ok(FontMetadata {
        family: truncate_name(family),
        style: truncate_name(style),
        weight,
        italic,
        monospaced,
        glyph_count,
        coverage,
    })
}

fn face_name(face: &ttf_parser::Face<'_>, name_id: u16) -> Option<String> {
    face.names()
        .into_iter()
        .filter(|name| name.name_id == name_id && name.is_unicode())
        .find_map(|name| name.to_string())
        .filter(|name| !name.trim().is_empty())
}

fn truncate_name(mut name: String) -> String {
    if name.len() > MAX_NAME_BYTES {
        let mut end = MAX_NAME_BYTES;
        while !name.is_char_boundary(end) {
            end -= 1;
        }
        name.truncate(end);
    }
    name
}

fn compress_ranges(codepoints: &[u32], limit: usize) -> Vec<(u32, u32)> {
    let mut ranges: Vec<(u32, u32)> = Vec::new();
    for &codepoint in codepoints {
        if let Some(last) = ranges.last_mut() {
            if codepoint == last.1.saturating_add(1) {
                last.1 = codepoint;
                continue;
            }
        }
        if ranges.len() >= limit {
            break;
        }
        ranges.push((codepoint, codepoint));
    }
    ranges
}

pub fn encode_cooked(metadata: &FontMetadata, bytes: &[u8]) -> Result<Vec<u8>, Error> {
    let font_len =
        u32::try_from(bytes.len()).map_err(|_| Error::Font("font data exceeds 4 GiB".into()))?;
    let mut out = Vec::with_capacity(64 + metadata.coverage.len() * 8 + bytes.len());
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
    write_string(&mut out, &metadata.family)?;
    write_string(&mut out, &metadata.style)?;
    out.extend_from_slice(&metadata.weight.to_le_bytes());
    let flags = u8::from(metadata.italic) | (u8::from(metadata.monospaced) << 1);
    out.push(flags);
    out.extend_from_slice(&metadata.glyph_count.to_le_bytes());
    let range_count = u32::try_from(metadata.coverage.len())
        .map_err(|_| Error::Font("coverage range count overflows".into()))?;
    out.extend_from_slice(&range_count.to_le_bytes());
    for &(start, end) in &metadata.coverage {
        out.extend_from_slice(&start.to_le_bytes());
        out.extend_from_slice(&end.to_le_bytes());
    }
    out.extend_from_slice(&font_len.to_le_bytes());
    out.extend_from_slice(bytes);
    Ok(out)
}

fn write_string(out: &mut Vec<u8>, text: &str) -> Result<(), Error> {
    let len =
        u32::try_from(text.len()).map_err(|_| Error::Font("font name length overflows".into()))?;
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(text.as_bytes());
    Ok(())
}

struct Reader<'a> {
    data: &'a [u8],
    position: usize,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, position: 0 }
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8], Error> {
        let end = self
            .position
            .checked_add(len)
            .ok_or_else(|| Error::Font("cooked font offset overflow".into()))?;
        let slice = self
            .data
            .get(self.position..end)
            .ok_or_else(|| Error::Font("cooked font is truncated".into()))?;
        self.position = end;
        Ok(slice)
    }

    fn u8(&mut self) -> Result<u8, Error> {
        let bytes = self.take(1)?;
        bytes
            .first()
            .copied()
            .ok_or_else(|| Error::Font("cooked font is truncated".into()))
    }

    fn u16(&mut self) -> Result<u16, Error> {
        let bytes = self.take(2)?;
        let array: [u8; 2] = bytes
            .try_into()
            .map_err(|_| Error::Font("cooked font is truncated".into()))?;
        Ok(u16::from_le_bytes(array))
    }

    fn u32(&mut self) -> Result<u32, Error> {
        let bytes = self.take(4)?;
        let array: [u8; 4] = bytes
            .try_into()
            .map_err(|_| Error::Font("cooked font is truncated".into()))?;
        Ok(u32::from_le_bytes(array))
    }

    fn string(&mut self) -> Result<String, Error> {
        let len = self.u32()? as usize;
        if len > MAX_NAME_BYTES {
            return Err(Error::Font("cooked font name is too long".into()));
        }
        let bytes = self.take(len)?;
        let text = std::str::from_utf8(bytes)
            .map_err(|_| Error::Font("cooked font name is not UTF-8".into()))?;
        Ok(text.to_string())
    }

    fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.position)
    }
}

pub fn decode_cooked(bytes: &[u8]) -> Result<CookedFontData, Error> {
    let mut reader = Reader::new(bytes);
    let magic = reader.take(4)?;
    if magic != MAGIC {
        return Err(Error::Font("cooked font has a bad magic".into()));
    }
    let version = reader.u32()?;
    if version != FORMAT_VERSION {
        return Err(Error::Font(format!(
            "unsupported cooked font version {version}"
        )));
    }
    let family = reader.string()?;
    let style = reader.string()?;
    let weight = reader.u16()?;
    let flags = reader.u8()?;
    if flags & !0b11 != 0 {
        return Err(Error::Font("cooked font has reserved flag bits".into()));
    }
    let glyph_count = reader.u32()?;
    let range_count = reader.u32()? as usize;
    if range_count > MAX_COVERAGE_RANGES * 16 {
        return Err(Error::Font(
            "cooked font coverage table is too large".into(),
        ));
    }
    let mut coverage = Vec::with_capacity(range_count.min(MAX_COVERAGE_RANGES));
    let mut previous_end: Option<u32> = None;
    for _ in 0..range_count {
        let start = reader.u32()?;
        let end = reader.u32()?;
        if start > end || end > 0x10_FFFF {
            return Err(Error::Font("cooked font coverage range is invalid".into()));
        }
        if let Some(previous) = previous_end
            && start <= previous
        {
            return Err(Error::Font(
                "cooked font coverage ranges are not sorted".into(),
            ));
        }
        previous_end = Some(end);
        coverage.push((start, end));
    }
    let font_len = reader.u32()? as usize;
    if font_len > MAX_FONT_BYTES {
        return Err(Error::Font(format!(
            "cooked font payload exceeds {MAX_FONT_BYTES} bytes"
        )));
    }
    if reader.remaining() != font_len {
        return Err(Error::Font(
            "cooked font payload length does not match the header".into(),
        ));
    }
    let font_bytes = reader.take(font_len)?.to_vec();
    let metadata = FontMetadata {
        family,
        style,
        weight,
        italic: flags & 1 != 0,
        monospaced: flags & 2 != 0,
        glyph_count,
        coverage,
    };
    // A cooked file can be stale or damaged; never hand unvalidated bytes to the renderer.
    let validated = validate_font_bytes(&font_bytes)?;
    if validated.family != metadata.family || validated.glyph_count != metadata.glyph_count {
        return Err(Error::Font(
            "cooked font metadata does not match the payload".into(),
        ));
    }
    Ok(CookedFontData {
        metadata,
        bytes: font_bytes,
    })
}

fn read_source_limited(source: &Path) -> Result<Vec<u8>, Error> {
    let metadata =
        fs::metadata(source).map_err(|err| Error::Font(format!("{}: {err}", source.display())))?;
    if metadata.len() > MAX_FONT_BYTES as u64 {
        return Err(Error::Font(format!(
            "{}: font exceeds {MAX_FONT_BYTES} bytes",
            source.display()
        )));
    }
    let bytes =
        fs::read(source).map_err(|err| Error::Font(format!("{}: {err}", source.display())))?;
    if bytes.len() > MAX_FONT_BYTES {
        return Err(Error::Font(format!(
            "{}: font exceeds {MAX_FONT_BYTES} bytes",
            source.display()
        )));
    }
    Ok(bytes)
}

fn revision_stale(path: &Path) -> Result<bool, Error> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(text.trim() != COOK_REVISION),
        Err(_) => Ok(true),
    }
}

fn stale(output: &Path, inputs: &[PathBuf]) -> Result<bool, Error> {
    let Ok(metadata) = fs::metadata(output) else {
        return Ok(true);
    };
    let cooked = metadata
        .modified()
        .map_err(|err| Error::Font(err.to_string()))?;
    for input in inputs {
        let Ok(metadata) = fs::metadata(input) else {
            continue;
        };
        let modified = metadata
            .modified()
            .map_err(|err| Error::Font(err.to_string()))?;
        if modified > cooked {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    const INTER: &[u8] = include_bytes!("../../ui/fonts/Inter-Regular.ttf");

    fn temp_root(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("anchor-font-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn validates_latin_cyrillic_metadata_and_compresses_coverage() {
        let metadata = validate_font_bytes(INTER).expect("valid font");
        assert_eq!(metadata.family, "Inter");
        assert!(metadata.weight >= 400);
        assert!(!metadata.monospaced);
        assert!(!metadata.italic);
        assert!(metadata.glyph_count > 100);
        assert!(metadata.has_codepoint('A'));
        assert!(metadata.has_codepoint('z'));
        assert!(metadata.has_codepoint('Я'));
        assert!(metadata.has_codepoint('ё'));
        assert!(!metadata.has_codepoint('\u{10FFFF}'));
        assert!(!metadata.coverage.is_empty());
        assert!(metadata.coverage.len() <= MAX_COVERAGE_RANGES);
    }

    #[test]
    fn rejects_broken_empty_and_truncated_font_bytes() {
        assert!(matches!(validate_font_bytes(&[]), Err(Error::Font(_))));
        assert!(matches!(
            validate_font_bytes(b"not a font at all"),
            Err(Error::Font(_))
        ));
        for length in [1usize, 16, INTER.len() / 2, INTER.len() - 8] {
            assert!(
                validate_font_bytes(&INTER[..length]).is_err(),
                "truncated font of {length} bytes must fail"
            );
        }
    }

    #[test]
    fn cooked_font_roundtrips_and_rejects_corruption() {
        let metadata = validate_font_bytes(INTER).expect("metadata");
        let encoded = encode_cooked(&metadata, INTER).expect("encode");
        let decoded = decode_cooked(&encoded).expect("decode");
        assert_eq!(decoded.metadata, metadata);
        assert_eq!(decoded.bytes, INTER);

        let mut bad_magic = encoded.clone();
        bad_magic[0] = b'X';
        assert!(decode_cooked(&bad_magic).is_err());
        let mut truncated = encoded.clone();
        truncated.truncate(encoded.len() - 10);
        assert!(decode_cooked(&truncated).is_err());
        let mut bad_version = encoded.clone();
        bad_version[4..8].copy_from_slice(&99u32.to_le_bytes());
        assert!(decode_cooked(&bad_version).is_err());
        assert!(decode_cooked(&[0u8; 3]).is_err());
    }

    #[test]
    fn cooking_writes_sidecar_and_font_artifact_and_recooks_on_change() {
        let root = temp_root("cook");
        let source = root.join("Inter-Regular.ttf");
        fs::write(&source, INTER).unwrap();
        assert!(read_import_settings(&source).unwrap().is_none());

        let first = prepare_font(&source).expect("cook");
        assert!(first.rebuilt);
        assert!(import_path(&source).is_file());
        assert!(first.font.is_file());
        assert_eq!(first.metadata.family, "Inter");
        let settings = read_import_settings(&source).unwrap().expect("sidecar");
        assert_eq!(
            AssetId::parse(&settings.guid).expect("guid").canonical(),
            first.id.canonical()
        );
        let loaded = load_cooked(&first.font).expect("load");
        assert_eq!(loaded.bytes, INTER);
        assert_eq!(loaded.metadata, first.metadata);

        let second = ensure_cooked(&source).expect("cached");
        assert!(!second.rebuilt);

        std::thread::sleep(std::time::Duration::from_millis(20));
        let mut changed = INTER.to_vec();
        // Changing bytes without breaking the font invalidates the mtime-based cook.
        changed.extend_from_slice(&[0u8; 4]);
        fs::write(&source, &changed).unwrap();
        let third = ensure_cooked(&source).expect("recook");
        assert!(third.rebuilt);
        assert_eq!(load_cooked(&third.font).expect("load").bytes, changed);

        let bad = root.join("broken.otf");
        fs::write(&bad, b"broken").unwrap();
        assert!(prepare_font(&bad).is_err());

        let wrong = root.join("image.png");
        fs::write(&wrong, b"png").unwrap();
        assert!(matches!(
            ensure_import_settings(&wrong),
            Err(Error::Font(_))
        ));

        let missing = root.join("missing.ttf");
        assert!(ensure_cooked(&missing).is_err());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn bad_sidecar_guid_and_settings_are_errors() {
        let root = temp_root("sidecar");
        let source = root.join("font.ttf");
        fs::write(&source, INTER).unwrap();
        fs::write(import_path(&source), b"not ron").unwrap();
        assert!(read_import_settings(&source).is_err());
        assert!(ensure_cooked(&source).is_err());

        write_import_settings(
            &source,
            &FontImportSettings {
                guid: "not-a-guid".to_string(),
            },
        )
        .unwrap();
        assert!(matches!(ensure_cooked(&source), Err(Error::Guid(_))));

        write_import_settings(
            &source,
            &FontImportSettings {
                guid: "11111111-1111-4111-8111-111111111111".to_string(),
            },
        )
        .unwrap();
        let cooked = ensure_cooked(&source).expect("cook with fixed guid");
        assert_eq!(
            cooked.id.canonical(),
            "11111111-1111-4111-8111-111111111111"
        );
        let _ = fs::remove_dir_all(&root);
    }
}
