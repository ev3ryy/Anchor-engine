mod bcn;
mod color;
mod ktx2;

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::Error;
use scene::AssetId;

pub use ktx2::Decoded as CookedImage;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CookedTexture {
    pub id: AssetId,
    pub ktx2: PathBuf,
    pub thumb: PathBuf,
    pub rebuilt: bool,
}

/// A decoded source image, unfiltered and uncooked. The editor previews with it so browsing a
/// folder writes no sidecar and no `cooked/` output.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preview {
    pub width: u32,
    pub height: u32,
    pub source_width: u32,
    pub source_height: u32,
    pub rgba: Vec<u8>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct ImportSettings {
    pub guid: String,
    pub usage: TextureUsage,
    pub max_extent: u32,
    #[serde(default)]
    pub mip_filter: MipFilter,
    #[serde(default)]
    pub ao: Option<String>,
    #[serde(default)]
    pub roughness: Option<String>,
    #[serde(default)]
    pub metallic: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, Default)]
pub enum MipFilter {
    #[default]
    Box,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub enum TextureUsage {
    Color,
    Normal,
    Linear,
    Orm,
    Hdri,
}

/// Bump when the cook output format changes so mtime-fresh KTX2 files are rebuilt.
const COOK_REVISION: &str = "bc7-mode6-v3";

pub fn ensure_cooked(source: &Path) -> Result<CookedTexture, Error> {
    let _frame = profile::frame!("cook");
    let settings = read_settings(source)?;
    let id = AssetId::parse(&settings.guid).ok_or_else(|| Error::Guid(settings.guid.clone()))?;
    let directory = source
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("cooked");
    let stem = id.canonical();
    let ktx2 = directory.join(format!("{stem}.ktx2"));
    let thumb = directory.join(format!("{stem}.thumb"));
    let revision = directory.join(format!("{stem}.rev"));
    let inputs = input_paths(source, &settings);
    let rebuilt = stale(&ktx2, &inputs)? || revision_stale(&revision)?;
    if rebuilt {
        profile::message(&source.display().to_string());
        let (file, preview) = cook_files(source, &settings)?;
        fs::create_dir_all(&directory).map_err(|err| Error::Texture(err.to_string()))?;
        fs::write(&ktx2, file).map_err(|err| Error::Texture(err.to_string()))?;
        fs::write(&thumb, preview).map_err(|err| Error::Texture(err.to_string()))?;
        fs::write(&revision, COOK_REVISION).map_err(|err| Error::Texture(err.to_string()))?;
    }
    Ok(CookedTexture {
        id,
        ktx2,
        thumb,
        rebuilt,
    })
}

fn revision_stale(path: &Path) -> Result<bool, Error> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(text.trim() != COOK_REVISION),
        Err(_) => Ok(true),
    }
}

pub fn thumbnail(source: &Path) -> Result<Vec<u8>, Error> {
    let cooked = ensure_cooked(source)?;
    fs::read(&cooked.thumb).map_err(|err| Error::Texture(err.to_string()))
}

/// Reads the cooked 128×128 RGBA thumbnail without cooking or writing anything.
///
/// `None` means there is no fresh cooked output for the current source and sidecar.
pub fn fresh_thumbnail(source: &Path) -> Result<Option<Vec<u8>>, Error> {
    if !import_path(source).is_file() {
        return Ok(None);
    }
    let settings = match read_settings(source) {
        Ok(settings) => settings,
        Err(_) => return Ok(None),
    };
    let Some(id) = AssetId::parse(&settings.guid) else {
        return Ok(None);
    };
    let directory = source
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("cooked");
    let stem = id.canonical();
    let thumb = directory.join(format!("{stem}.thumb"));
    let revision = directory.join(format!("{stem}.rev"));
    let current = fs::read_to_string(&revision)
        .map(|text| text.trim() == COOK_REVISION)
        .unwrap_or(false);
    if !current || stale(&thumb, &input_paths(source, &settings)).unwrap_or(true) {
        return Ok(None);
    }
    let bytes = match fs::read(&thumb) {
        Ok(bytes) => bytes,
        Err(_) => return Ok(None),
    };
    if bytes.len() != (128 * 128 * 4) {
        return Ok(None);
    }
    Ok(Some(bytes))
}

/// Decodes `source` and fits it to `max_extent` without writing anything.
///
/// `.hdr`/`.exr` are read in linear light; everything else through sRGB.
pub fn preview(source: &Path, max_extent: u32) -> Result<Preview, Error> {
    let hdri = is_hdri(source);
    let (source_width, source_height, width, height, pixels) = if hdri {
        let (source_width, source_height, pixels) = load_hdri(source)?;
        let image = color::fit(
            color::Image {
                width: source_width,
                height: source_height,
                pixels,
            },
            max_extent,
            color::WorkingSpace::Linear,
        );
        let rgba = color::to_rgba8(&image, color::WorkingSpace::Linear);
        (source_width, source_height, image.width, image.height, rgba)
    } else {
        let (source_width, source_height, pixels) = load_rgba(source)?;
        let image = color::from_rgba8(
            source_width,
            source_height,
            &pixels,
            color::WorkingSpace::Srgb,
        );
        let image = color::fit(image, max_extent, color::WorkingSpace::Srgb);
        let rgba = color::to_rgba8(&image, color::WorkingSpace::Srgb);
        (source_width, source_height, image.width, image.height, rgba)
    };
    let mut bytes = Vec::with_capacity((width * height * 4) as usize);
    for pixel in pixels {
        bytes.extend_from_slice(&pixel);
    }
    Ok(Preview {
        width,
        height,
        source_width,
        source_height,
        rgba: bytes,
    })
}

fn is_hdri(source: &Path) -> bool {
    source
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            extension.eq_ignore_ascii_case("hdr") || extension.eq_ignore_ascii_case("exr")
        })
}

/// The import sidecar beside `source` (`<name>.import.ron`), whether or not it exists.
pub fn import_path(source: &Path) -> PathBuf {
    let name = source
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("texture");
    source.with_file_name(format!("{name}.import.ron"))
}

pub fn parse_import_settings(text: &str) -> Result<ImportSettings, Error> {
    ron::Options::default()
        .with_default_extension(ron::extensions::Extensions::IMPLICIT_SOME)
        .from_str(text)
        .map_err(|err| Error::Texture(err.to_string()))
}

pub fn format_import_settings(settings: &ImportSettings) -> Result<String, Error> {
    ron::ser::to_string_pretty(settings, ron::ser::PrettyConfig::default())
        .map_err(|err| Error::Texture(err.to_string()))
}

/// `None` when the image has no sidecar: it was never imported as an asset.
pub fn read_import_settings(source: &Path) -> Result<Option<ImportSettings>, Error> {
    match fs::read_to_string(import_path(source)) {
        Ok(text) => parse_import_settings(&text).map(Some),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(Error::Texture(err.to_string())),
    }
}

pub fn write_import_settings(source: &Path, settings: &ImportSettings) -> Result<(), Error> {
    let text = format_import_settings(settings)?;
    crate::write_atomic(&import_path(source), text.as_bytes())
        .map_err(|err| Error::Texture(err.to_string()))
}

/// Writes an import sidecar when the image has none, then cooks it.
pub fn prepare_texture(source: &Path, usage: TextureUsage) -> Result<CookedTexture, Error> {
    let sidecar = import_path(source);
    if !sidecar.exists() {
        let settings = ImportSettings {
            guid: crate::fresh_guid(),
            usage,
            max_extent: 2048,
            mip_filter: MipFilter::Box,
            ao: None,
            roughness: None,
            metallic: None,
        };
        write_import_settings(source, &settings)?;
    }
    ensure_cooked(source)
}

/// Writes a Color import sidecar when the image has none, then cooks it.
pub fn prepare_color_texture(source: &Path) -> Result<CookedTexture, Error> {
    prepare_texture(source, TextureUsage::Color)
}

/// Writes an HDRI import sidecar when the file has none, then cooks it.
/// Only Radiance `.hdr` and OpenEXR `.exr` are accepted.
pub fn prepare_hdri(source: &Path) -> Result<CookedTexture, Error> {
    let extension = source
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("");
    if !extension.eq_ignore_ascii_case("hdr") && !extension.eq_ignore_ascii_case("exr") {
        return Err(Error::Texture("skybox must be an .hdr or .exr file".into()));
    }
    prepare_texture(source, TextureUsage::Hdri)
}

pub fn parse_ktx2(bytes: &[u8]) -> Result<CookedImage, Error> {
    ktx2::read(bytes)
}

pub fn load_ktx2(path: &Path) -> Result<CookedImage, Error> {
    let bytes = fs::read(path).map_err(|err| Error::Texture(err.to_string()))?;
    parse_ktx2(&bytes)
}

pub fn ktx2_header(path: &Path) -> Result<ktx2::Header, Error> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = fs::File::open(path).map_err(|err| Error::Texture(err.to_string()))?;
    let mut head = [0u8; 80];
    file.read_exact(&mut head)
        .map_err(|err| Error::Texture(err.to_string()))?;
    let prefix = ktx2::prefix_len(&head)?;
    let mut buffer = vec![0u8; prefix];
    buffer[..80].copy_from_slice(&head);
    file.seek(SeekFrom::Start(80))
        .map_err(|err| Error::Texture(err.to_string()))?;
    file.read_exact(&mut buffer[80..])
        .map_err(|err| Error::Texture(err.to_string()))?;
    ktx2::parse_header(&buffer)
}

/// Reads only the mip levels `[from_level ..]` into a packed buffer whose first level is
/// relabelled level 0 of the returned image metadata.
pub fn load_ktx2_levels(path: &Path, from_level: u32) -> Result<CookedImage, Error> {
    use std::io::{Read, Seek, SeekFrom};
    let header = ktx2_header(path)?;
    if from_level >= header.levels {
        return Err(Error::Texture("ktx2 level is out of range".into()));
    }
    let mut file = fs::File::open(path).map_err(|err| Error::Texture(err.to_string()))?;
    let mut head = [0u8; 80];
    file.read_exact(&mut head)
        .map_err(|err| Error::Texture(err.to_string()))?;
    let prefix = ktx2::prefix_len(&head)?;
    let mut buffer = vec![0u8; prefix];
    buffer[..80].copy_from_slice(&head);
    file.seek(SeekFrom::Start(80))
        .map_err(|err| Error::Texture(err.to_string()))?;
    file.read_exact(&mut buffer[80..])
        .map_err(|err| Error::Texture(err.to_string()))?;
    let entries = ktx2::level_entries(&buffer)?;
    let mut payload = Vec::new();
    let mut levels = Vec::new();
    for (index, entry) in entries.iter().enumerate().skip(from_level as usize) {
        let (width, height) =
            ktx2::level_extent_at(header.width, header.height, index as u32);
        let expected = ktx2::level_byte_count(header.format, width, height)?;
        if entry.length != expected as u64 {
            return Err(Error::Texture("ktx2 level has the wrong size".into()));
        }
        let offset = payload.len();
        let end = payload.len() + entry.length as usize;
        payload.resize(end, 0);
        file.seek(SeekFrom::Start(entry.offset))
            .map_err(|err| Error::Texture(err.to_string()))?;
        file.read_exact(&mut payload[offset..end])
            .map_err(|err| Error::Texture(err.to_string()))?;
        levels.push(ktx2::Level {
            width,
            height,
            offset,
            bytes: entry.length as usize,
        });
    }
    Ok(CookedImage {
        format: header.format,
        width: header.width,
        height: header.height,
        bytes: payload,
        levels,
    })
}

fn read_settings(source: &Path) -> Result<ImportSettings, Error> {
    let sidecar = import_path(source);
    let text = fs::read_to_string(&sidecar).map_err(|err| Error::Texture(err.to_string()))?;
    ron::Options::default()
        .with_default_extension(ron::extensions::Extensions::IMPLICIT_SOME)
        .from_str(&text)
        .map_err(|err| Error::Texture(err.to_string()))
}

fn input_paths(source: &Path, settings: &ImportSettings) -> Vec<PathBuf> {
    let mut paths = vec![source.to_path_buf(), import_path(source)];
    if settings.usage == TextureUsage::Orm {
        for extra in [&settings.ao, &settings.roughness, &settings.metallic]
            .into_iter()
            .flatten()
        {
            paths.push(resolve(source, extra));
        }
    }
    paths
}

fn stale(output: &Path, inputs: &[PathBuf]) -> Result<bool, Error> {
    let Ok(metadata) = fs::metadata(output) else {
        return Ok(true);
    };
    let cooked = metadata
        .modified()
        .map_err(|err| Error::Texture(err.to_string()))?;
    for input in inputs {
        let modified = fs::metadata(input)
            .and_then(|metadata| metadata.modified())
            .map_err(|err| Error::Texture(err.to_string()))?;
        if modified > cooked {
            return Ok(true);
        }
    }
    Ok(false)
}

fn cook_files(source: &Path, settings: &ImportSettings) -> Result<(Vec<u8>, Vec<u8>), Error> {
    if settings.usage == TextureUsage::Hdri {
        return cook_hdri(source, settings);
    }
    let _ = settings.mip_filter;
    let (space, format, _single) = match settings.usage {
        TextureUsage::Color => (color::WorkingSpace::Srgb, ktx2::BC7_SRGB, false),
        TextureUsage::Normal => (color::WorkingSpace::Normal, ktx2::BC5_UNORM, false),
        TextureUsage::Linear => {
            let single = is_single_channel(source)?;
            (
                color::WorkingSpace::Linear,
                if single {
                    ktx2::BC4_UNORM
                } else {
                    ktx2::BC7_UNORM
                },
                single,
            )
        }
        TextureUsage::Orm => (color::WorkingSpace::Linear, ktx2::BC7_UNORM, false),
        TextureUsage::Hdri => unreachable!("hdri is cooked above"),
    };
    let (width, height, rgba) = if settings.usage == TextureUsage::Orm {
        load_orm(source, settings)?
    } else {
        load_rgba(source)?
    };
    let image = color::from_rgba8(width, height, &rgba, space);
    let image = color::fit(image, settings.max_extent, space);
    let levels = color::chain(image, space);
    let encoded = levels
        .iter()
        .map(|level| encode_level(format, level, space))
        .collect::<Vec<_>>();
    let file = ktx2::write(format, levels[0].width, levels[0].height, &encoded)?;
    let preview = color::resize(&levels[0], 128, 128, space);
    let thumb = color::to_rgba8(&preview, space);
    let mut bytes = Vec::with_capacity(thumb.len() * 4);
    for pixel in thumb {
        bytes.extend_from_slice(&pixel);
    }
    Ok((file, bytes))
}

fn cook_hdri(source: &Path, settings: &ImportSettings) -> Result<(Vec<u8>, Vec<u8>), Error> {
    let (width, height, pixels) = load_hdri(source)?;
    let image = color::fit(
        color::Image {
            width,
            height,
            pixels,
        },
        settings.max_extent,
        color::WorkingSpace::Linear,
    );
    let levels = color::chain(image, color::WorkingSpace::Linear);
    let encoded = levels.iter().map(encode_rgba16f).collect::<Vec<_>>();
    let file = ktx2::write(
        ktx2::RGBA16_SFLOAT,
        levels[0].width,
        levels[0].height,
        &encoded,
    )?;
    let preview = color::resize(&levels[0], 128, 128, color::WorkingSpace::Linear);
    let thumb = color::to_rgba8(&preview, color::WorkingSpace::Linear);
    let mut bytes = Vec::with_capacity(thumb.len() * 4);
    for pixel in thumb {
        bytes.extend_from_slice(&pixel);
    }
    Ok((file, bytes))
}

fn encode_rgba16f(level: &color::Image) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(level.pixels.len() * 8);
    for pixel in &level.pixels {
        for channel in pixel {
            let finite = if channel.is_finite() { *channel } else { 0.0 };
            bytes.extend_from_slice(&f32_to_f16(finite).to_le_bytes());
        }
    }
    bytes
}

fn f32_to_f16(value: f32) -> u16 {
    let bits = value.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exponent = ((bits >> 23) & 0xff) as i32;
    let mantissa = bits & 0x7f_ffff;
    if exponent == 255 {
        let nan = if mantissa == 0 { 0 } else { 0x200 };
        return sign | 0x7c00 | nan;
    }
    let unbiased = exponent - 127;
    if unbiased > 15 {
        // Max finite half. Inf texels poison bloom (Inf/Inf → NaN → black frame).
        return sign | 0x7bff;
    }
    if unbiased < -14 {
        if unbiased < -24 {
            return sign;
        }
        let mantissa = mantissa | 0x80_0000;
        let shift = (-1 - unbiased) as u32;
        return sign | (mantissa >> shift) as u16;
    }
    sign | ((unbiased + 15) as u16) << 10 | (mantissa >> 13) as u16
}

fn encode_level(format: u32, level: &color::Image, space: color::WorkingSpace) -> Vec<u8> {
    let rgba = color::to_rgba8(level, space);
    let blocks = pad_blocks(level.width, level.height, &rgba);
    match format {
        ktx2::BC4_UNORM => bcn::encode_bc4(&blocks),
        ktx2::BC5_UNORM => bcn::encode_bc5(&blocks),
        _ => bcn::encode_bc7(&blocks),
    }
}

fn pad_blocks(width: u32, height: u32, pixels: &[[u8; 4]]) -> Vec<[u8; 4]> {
    let blocks_x = (width + 3) / 4;
    let blocks_y = (height + 3) / 4;
    let mut out = Vec::with_capacity((blocks_x * blocks_y * 16) as usize);
    for block_y in 0..blocks_y {
        for block_x in 0..blocks_x {
            for local_y in 0..4 {
                for local_x in 0..4 {
                    let x = (block_x * 4 + local_x).min(width - 1);
                    let y = (block_y * 4 + local_y).min(height - 1);
                    out.push(pixels[(y * width + x) as usize]);
                }
            }
        }
    }
    out
}

fn load_hdri(path: &Path) -> Result<(u32, u32, Vec<[f32; 4]>), Error> {
    let image = image::open(path).map_err(|err| Error::Texture(err.to_string()))?;
    let rgba = image.into_rgba32f();
    let pixels = rgba.pixels().map(|pixel| pixel.0).collect();
    Ok((rgba.width(), rgba.height(), pixels))
}

fn load_rgba(path: &Path) -> Result<(u32, u32, Vec<[u8; 4]>), Error> {
    let image = image::open(path).map_err(|err| Error::Texture(err.to_string()))?;
    let rgba = image.to_rgba8();
    let pixels = rgba
        .pixels()
        .map(|pixel| [pixel[0], pixel[1], pixel[2], pixel[3]])
        .collect();
    Ok((rgba.width(), rgba.height(), pixels))
}

fn is_single_channel(path: &Path) -> Result<bool, Error> {
    let image = image::open(path).map_err(|err| Error::Texture(err.to_string()))?;
    Ok(matches!(
        image.color(),
        image::ColorType::L8
            | image::ColorType::L16
            | image::ColorType::La8
            | image::ColorType::La16
    ))
}

fn load_orm(source: &Path, settings: &ImportSettings) -> Result<(u32, u32, Vec<[u8; 4]>), Error> {
    let ao = channel(source, settings.ao.as_deref(), 0)?;
    let roughness = channel(source, settings.roughness.as_deref(), 1)?;
    let metallic = channel(source, settings.metallic.as_deref(), 2)?;
    if ao.1 != roughness.1 || ao.1 != metallic.1 || ao.2 != roughness.2 || ao.2 != metallic.2 {
        return Err(Error::Texture("orm channels must share one extent".into()));
    }
    let pixels =
        ao.0.into_iter()
            .zip(roughness.0)
            .zip(metallic.0)
            .map(|((ao, roughness), metallic)| [ao, roughness, metallic, 255])
            .collect();
    Ok((ao.1, ao.2, pixels))
}

fn channel(
    source: &Path,
    relative: Option<&str>,
    component: usize,
) -> Result<(Vec<u8>, u32, u32), Error> {
    let (sample, path) = match relative {
        Some(relative) => (0, resolve(source, relative)),
        None => (component, source.to_path_buf()),
    };
    let (width, height, pixels) = load_rgba(&path)?;
    Ok((
        pixels.into_iter().map(|pixel| pixel[sample]).collect(),
        width,
        height,
    ))
}

fn resolve(source: &Path, relative: &str) -> PathBuf {
    source
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(relative)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::time::Instant;

    use scene::AssetId;

    use super::{ensure_cooked, ktx2_header, load_ktx2_levels, thumbnail};
    use crate::pak::{self, Kind};
    use crate::texture::bcn::encode_bc7;
    use crate::texture::ktx2::{self, read};

    const GUID: &str = "00112233-4455-6677-8899-aabbccddeeff";

    #[test]
    fn header_and_tail_only_touch_requested_levels() {
        let root = std::env::temp_dir().join(format!("engine-ktx-tail-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let levels = vec![vec![1u8; 64], vec![2u8; 16], vec![3u8; 16], vec![4u8; 16]];
        let file = ktx2::write(ktx2::BC7_SRGB, 8, 8, &levels).unwrap();
        let path = root.join("tail.ktx2");
        fs::write(&path, &file).unwrap();
        let header = ktx2_header(&path).expect("header");
        assert_eq!(header.format, ktx2::BC7_SRGB);
        assert_eq!((header.width, header.height, header.levels), (8, 8, 4));
        let tail = load_ktx2_levels(&path, 2).expect("tail");
        assert_eq!(tail.levels.len(), 2);
        assert_eq!((tail.levels[0].width, tail.levels[0].height), (2, 2));
        assert_eq!((tail.levels[1].width, tail.levels[1].height), (1, 1));
        assert_eq!(tail.bytes.len(), 32);
        assert_eq!(&tail.bytes[..16], &levels[2][..]);
        assert_eq!(&tail.bytes[16..], &levels[3][..]);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn cook_writes_ktx2_thumb_and_skips_a_fresh_file() {
        let root = std::env::temp_dir().join(format!("engine-tex-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let source = root.join("wood.png");
        write_png(&source, 8, 8, |x, _| {
            if x < 4 {
                [0, 0, 0, 255]
            } else {
                [255, 255, 255, 255]
            }
        });
        fs::write(
            root.join("wood.png.import.ron"),
            format!(
                r#"(
                    guid: "{GUID}",
                    usage: Color,
                    max_extent: 2048,
                    mip_filter: Box,
                )"#
            ),
        )
        .unwrap();

        let first = ensure_cooked(&source).expect("cook");
        assert!(first.rebuilt);
        let file = fs::read(&first.ktx2).unwrap();
        assert_eq!(
            u32::from_le_bytes(file[12..16].try_into().unwrap()),
            ktx2::BC7_SRGB
        );
        let decoded = read(&file).expect("ktx");
        assert_eq!(decoded.levels.len(), 4);
        assert_eq!(
            decoded
                .levels
                .iter()
                .map(|level| level.bytes)
                .collect::<Vec<_>>(),
            vec![64, 16, 16, 16]
        );
        let preview = thumbnail(&source).expect("thumb");
        assert_eq!(preview.len(), 128 * 128 * 4);
        let second = ensure_cooked(&source).expect("cached");
        assert!(!second.rebuilt);

        let id = AssetId::parse(GUID).unwrap();
        let packed = pak::write(&[pak::Entry {
            id,
            kind: Kind::Texture,
            bytes: &file,
        }])
        .expect("pak");
        let archive = pak::Pak::parse(packed.as_slice()).expect("parse");
        assert_eq!(archive.get(id).unwrap().0, Kind::Texture);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn hdri_cooks_radiance_and_exr_and_rejects_png() {
        let root = std::env::temp_dir().join(format!("engine-hdri-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let png = root.join("sky.png");
        write_png(&png, 1, 1, |_, _| [255, 255, 255, 255]);
        let rejected = super::prepare_hdri(&png).unwrap_err();
        assert!(rejected.to_string().contains(".hdr"), "{rejected}");

        let hdr = root.join("sky.hdr");
        let mut radiance = b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y 1 +X 1\n".to_vec();
        radiance.extend_from_slice(&[255, 255, 255, 129]);
        fs::write(&hdr, radiance).unwrap();
        let cooked = super::prepare_hdri(&hdr).expect("hdr");
        let decoded = read(&fs::read(cooked.ktx2).unwrap()).expect("ktx");
        assert_eq!(decoded.format, ktx2::RGBA16_SFLOAT);
        assert_eq!(decoded.width, 1);
        let red = f16_to_f32(u16::from_le_bytes(decoded.bytes[0..2].try_into().unwrap()));
        assert!(red > 1.5, "{red}");

        let exr = root.join("sky.exr");
        let buffer = image::ImageBuffer::<image::Rgba<f32>, Vec<f32>>::from_raw(
            1,
            1,
            vec![4.0, 0.25, 0.0, 1.0],
        )
        .unwrap();
        image::DynamicImage::ImageRgba32F(buffer)
            .save(&exr)
            .expect("write exr");
        let cooked = super::prepare_hdri(&exr).expect("exr");
        let decoded = read(&fs::read(cooked.ktx2).unwrap()).expect("ktx");
        assert_eq!(decoded.format, ktx2::RGBA16_SFLOAT);
        let red = f16_to_f32(u16::from_le_bytes(decoded.bytes[0..2].try_into().unwrap()));
        assert!((red - 4.0).abs() < 0.01, "{red}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn f16_clamps_hdr_overflow_to_finite_max() {
        assert_eq!(super::f32_to_f16(65504.0), 0x7bff);
        assert_eq!(super::f32_to_f16(1.0e10), 0x7bff);
        assert_eq!(super::f32_to_f16(-1.0e10), 0xfbff);
        assert_ne!(super::f32_to_f16(1.0e10), 0x7c00);
    }

    fn f16_to_f32(bits: u16) -> f32 {
        let sign = ((bits & 0x8000) as u32) << 16;
        let exponent = ((bits >> 10) & 0x1f) as i32;
        let mantissa = (bits & 0x3ff) as u32;
        let value = if exponent == 0 {
            if mantissa == 0 {
                sign
            } else {
                let mut mantissa = mantissa;
                let mut exponent = -14;
                while mantissa & 0x400 == 0 {
                    mantissa <<= 1;
                    exponent -= 1;
                }
                sign | ((exponent + 127) as u32) << 23 | (mantissa & 0x3ff) << 13
            }
        } else if exponent == 31 {
            sign | 0x7f80_0000 | mantissa << 13
        } else {
            sign | ((exponent + 112) as u32) << 23 | mantissa << 13
        };
        f32::from_bits(value)
    }

    #[test]
    fn orm_packs_three_channels_into_bc7_unorm() {
        let root = std::env::temp_dir().join(format!("engine-orm-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let source = root.join("orm.png");
        write_png(&source, 4, 4, |_, _| [255, 0, 0, 255]);
        write_png(&root.join("ao.png"), 4, 4, |_, _| [255, 0, 0, 255]);
        write_png(&root.join("rough.png"), 4, 4, |_, _| [128, 0, 0, 255]);
        write_png(&root.join("metal.png"), 4, 4, |_, _| [0, 0, 0, 255]);
        fs::write(
            root.join("orm.png.import.ron"),
            r#"(
                guid: "00112233-4455-6677-8899-aabbccddeeff",
                usage: Orm,
                max_extent: 2048,
                mip_filter: Box,
                ao: "ao.png",
                roughness: "rough.png",
                metallic: "metal.png",
            )"#,
        )
        .unwrap();
        let cooked = ensure_cooked(&source).expect("orm");
        let file = fs::read(cooked.ktx2).unwrap();
        assert_eq!(
            u32::from_le_bytes(file[12..16].try_into().unwrap()),
            ktx2::BC7_UNORM
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn orm_without_channel_files_reads_rgb_from_the_source() {
        let root = std::env::temp_dir().join(format!("engine-orm-packed-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let source = root.join("packed.png");
        write_png(&source, 4, 4, |_, _| [40, 180, 90, 255]);
        fs::write(
            root.join("packed.png.import.ron"),
            r#"(
                guid: "00112233-4455-6677-8899-aabbccddeeff",
                usage: Orm,
                max_extent: 2048,
                mip_filter: Box,
            )"#,
        )
        .unwrap();
        let cooked = ensure_cooked(&source).expect("packed orm");
        let file = fs::read(cooked.ktx2).unwrap();
        let decoded = read(&file).expect("ktx");
        assert_eq!(decoded.format, ktx2::BC7_UNORM);
        let block: [u8; 16] = decoded.bytes[decoded.levels[0].offset..][..16]
            .try_into()
            .unwrap();
        let pixels = crate::texture::bcn::decode_bc7_mode6(&block);
        for pixel in pixels {
            assert!((pixel[0] as i32 - 40).abs() <= 2, "{pixel:?}");
            assert!((pixel[1] as i32 - 180).abs() <= 2, "{pixel:?}");
            assert!((pixel[2] as i32 - 90).abs() <= 2, "{pixel:?}");
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn single_channel_linear_cooks_bc4() {
        let root = std::env::temp_dir().join(format!("engine-bc4-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let source = root.join("mask.png");
        let gray = image::GrayImage::from_raw(8, 8, vec![200; 64]).expect("gray");
        gray.save(&source).expect("png");
        fs::write(
            root.join("mask.png.import.ron"),
            r#"(
                guid: "ffeeddcc-bbaa-9988-7766-554433221100",
                usage: Linear,
                max_extent: 2048,
                mip_filter: Box,
            )"#,
        )
        .unwrap();
        let cooked = ensure_cooked(&source).expect("bc4");
        let file = fs::read(cooked.ktx2).unwrap();
        assert_eq!(
            u32::from_le_bytes(file[12..16].try_into().unwrap()),
            ktx2::BC4_UNORM
        );
        let decoded = read(&file).expect("ktx");
        assert_eq!(
            decoded
                .levels
                .iter()
                .map(|level| level.bytes)
                .collect::<Vec<_>>(),
            vec![32, 8, 8, 8]
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn rgb_png_reaches_bc7_as_rgba8() {
        let root = std::env::temp_dir().join(format!("engine-rgb-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let source = root.join("rubber_tiles_diff_1k.png");
        let rgb = image::RgbImage::from_raw(4, 4, [32, 64, 96].repeat(16)).expect("rgb");
        rgb.save(&source).expect("png");
        let (width, height, pixels) = super::load_rgba(&source).expect("rgba");
        assert_eq!((width, height), (4, 4));
        assert!(pixels.iter().all(|pixel| *pixel == [32, 64, 96, 255]));
        let encoded = encode_bc7(&pixels);
        assert_eq!(encoded.len(), 16);
        assert_eq!(encoded[0] & 0x7F, 0x40);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn mode6_megapixel_stays_offline() {
        let pixels = vec![[180, 40, 20, 255]; 1024 * 1024];
        let started = Instant::now();
        let encoded = encode_bc7(&pixels);
        let elapsed = started.elapsed();
        assert_eq!(encoded.len(), 1024 * 1024);
        assert!(
            elapsed.as_secs() < 15,
            "bc7 mode 6 took {elapsed:?} for 1024²"
        );
        eprintln!("bc7 mode 6 1024²: {elapsed:?}");
    }

    fn write_png(
        path: &std::path::Path,
        width: u32,
        height: u32,
        pixel: impl Fn(u32, u32) -> [u8; 4],
    ) {
        let mut bytes = Vec::with_capacity((width * height * 4) as usize);
        for y in 0..height {
            for x in 0..width {
                bytes.extend_from_slice(&pixel(x, y));
            }
        }
        let image = image::RgbaImage::from_raw(width, height, bytes).expect("image");
        image.save(path).expect("png");
    }
}
