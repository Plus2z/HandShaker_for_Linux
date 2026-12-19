use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use chrono::Utc;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tiff::decoder::{Decoder, DecodingResult};
use tiff::ColorType;
use tokio::io::AsyncWriteExt;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::dto::{AssetImportProgressDto, AssetPackCountsDto, AssetPackStatusDto};
use crate::media_bridge::MediaBridge;

pub const OFFICIAL_DMG_URL: &str = "https://dl2.smartisan.com/app/HandShaker.v2.5.6.dmg";
pub const OFFICIAL_DMG_SHA256: &str =
    "a263e0713a2d6d41b7fb9323fa0b145e35a8fc9086b6ff6253f9b9abda7ede16";
pub const FALLBACK_DMG_URL: &str = "https://github.com/rianlu/handshaker-mac-maintained/releases/download/v2.5.6-r6/handshaker-mac-maintained-2.5.6-r6-x86_64.dmg";

pub const OFFICIAL_SOURCE_LABEL: &str = "Smartisan HandShaker v2.5.6 (macOS DMG)";
pub const FALLBACK_SOURCE_LABEL: &str = "handshaker-mac-maintained v2.5.6-r6 (GitHub)";

const MAX_DOWNLOAD_BYTES: u64 = 200 * 1024 * 1024;
const MAX_SINGLE_ASSET_BYTES: u64 = 32 * 1024 * 1024;
const MIN_ASSET_BYTES: u64 = 32;
const MANIFEST_FILE_NAME: &str = "manifest.json";

/// Exact stem -> logical slot mappings verified from `HandShaker.v2.5.6.dmg`
/// (`HandShaker/HandShaker.app/Contents/Resources/`).
const EXACT_STEM_SLOTS: &[(&str, &str)] = &[
    // Brand
    ("AppIcon", "appIcon"),
    // Chrome textures
    ("toolbar_bg", "toolbarBg"),
    ("tableview_header_bg", "tableHeaderBg"),
    ("content_header_shadow", "headerShadow"),
    // Welcome / connection
    ("Common_phone", "welcomePhone"),
    ("intro_wifi", "welcomeWifi"),
    ("intro_usb", "welcomeUsb"),
    ("intro_radar", "welcomeRadar"),
    ("intro_trust_alert", "trustAlertZh"),
    ("intro_trust_alert_en", "trustAlertEn"),
    ("wifi_phone_other_n", "wifiPhone"),
    ("wifi_phone_smartisan_n", "wifiPhoneSmartisan"),
    ("wifisign", "wifiSign"),
    // Sidebar navigation (unified @2x icons from Assets.car)
    ("HandShaker_边栏导航_连接手机HandShaker_icon", "navConnect"),
    ("HandShaker_边栏导航_全部文件", "navFiles"),
    ("HandShaker_边栏导航_图片icon", "navPhotos"),
    ("HandShaker_边栏导航_视频icon", "navVideos"),
    ("HandShaker_边栏导航_音乐icon", "navMusic"),
    ("HandShaker_边栏导航_剪贴板icon", "navClipboard"),
    ("HandShaker_边栏导航_下载icon", "navTransfers"),
    ("HandShaker_同步设置icon_norml_", "navSettings"),
    // Sidebar fallbacks & chrome actions (loose Resources/*.tiff)
    ("sdcardIcon", "sdcardIcon"),
    ("folder_photo", "folderPhoto"),
    ("folder_music", "folderMusic"),
    ("PreferencesDevice", "settingsDevice"),
    ("ejectIcon", "disconnectIcon"),
    ("trashIcon", "trashIcon"),
    ("back_btn", "navBack"),
    ("SFPathbar-separator", "pathSeparator"),
    ("ascendingSortIndicator", "sortAsc"),
    ("descendingSortIndicator", "sortDesc"),
    // File & folder icons
    ("icon_folder", "fileFolder"),
    ("folder_camer", "folderCamera"),
    ("folder_download", "folderDownload"),
    ("folder_ringtone", "folderRingtone"),
    ("folder_system", "folderSystem"),
    ("icon_other", "fileOther"),
    ("icon_pic", "fileImage"),
    ("icon_video", "fileVideo"),
    ("icon_audio", "fileAudio"),
    ("icon_apk", "fileApk"),
    ("icon_zip", "fileZip"),
    ("icon_rar", "fileRar"),
    ("icon_7z", "file7z"),
    ("icon_pdf", "filePdf"),
    ("icon_txt", "fileTxt"),
    ("icon_doc", "fileDoc"),
    ("icon_xls", "fileXls"),
    ("icon_ppt", "filePpt"),
    // Storage bar icons (original Chinese stems in macOS Resources)
    ("HandShaker_连接手机信息_电量icon_", "storageBattery"),
    ("HandShaker_连接手机信息_图片视频icon_", "storageMedia"),
    ("HandShaker_连接手机信息_音频icon_", "storageAudio"),
    ("HandShaker_连接手机信息_下载内容icon_", "storageDownloads"),
    ("HandShaker_连接手机信息_应用icon_", "storageApps"),
    ("HandShaker_连接手机信息_缓存数据icon_", "storageCache"),
    ("HandShaker_连接手机信息_其他内容icon_", "storageOther"),
    ("HandShaker_连接手机信息_可用空间icon_", "storageFree"),
    // Empty-state illustrations
    ("empty_file", "emptyFiles"),
    ("empty_photo", "emptyPhotos"),
    ("empty_video", "emptyVideos"),
    ("empty_music", "emptyMusic"),
    ("empty_clipboard", "emptyClipboard"),
    ("empty_download", "emptyTransfers"),
    // Media details
    ("albumFrame1", "albumFrame"),
    ("audioAlbum", "audioAlbumFallback"),
    ("brokenImage", "brokenImage"),
    ("audio_play", "audioPlay"),
    ("audio_pause", "audioPause"),
    ("audio_close", "audioClose"),
    // Sound
    ("empty_trash", "soundEmptyTrash"),
];

/// Fallback aliases used only when `Assets.car` did not provide the unified `nav*` icons
/// (note: `videoIcon.tiff` is white-on-transparent so it is intentionally not used as `navVideos`).
const ALIAS_SLOTS: &[(&str, &str)] = &[
    ("sdcardIcon", "navFiles"),
    ("folderPhoto", "navPhotos"),
    ("folderMusic", "navMusic"),
    ("settingsDevice", "navSettings"),
];

/// Total number of unique logical slots exposed in the UI summary.
pub fn total_known_slots() -> usize {
    let mut unique: HashSet<&str> = HashSet::new();
    for &(_, slot) in EXACT_STEM_SLOTS {
        unique.insert(slot);
    }
    for &(_, dst) in ALIAS_SLOTS {
        unique.insert(dst);
    }
    unique.len()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AssetManifestEntry {
    pub category: String,
    pub filename: String,
    pub relative_source: String,
    pub size_bytes: u64,
    pub sha256: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AssetManifest {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    #[serde(default)]
    pub generated_at: String,
    #[serde(default)]
    pub imported_at: Option<String>,
    #[serde(default)]
    pub revision: u64,
    #[serde(default)]
    pub source_kind: Option<String>,
    #[serde(default)]
    pub source_label: Option<String>,
    #[serde(default)]
    pub counts: AssetPackCountsDto,
    #[serde(default)]
    pub total_bytes: u64,
    #[serde(default)]
    pub launcher_icon_installed: bool,
    #[serde(default)]
    pub slots: HashMap<String, String>,
    #[serde(default)]
    pub assets: Vec<AssetManifestEntry>,
}

fn default_schema_version() -> u32 {
    1
}

pub fn default_assets_dir() -> PathBuf {
    dirs::data_dir()
        .or_else(|| dirs::home_dir().map(|h| h.join(".local").join("share")))
        .unwrap_or_else(|| PathBuf::from("."))
        .join("handshaker-linux")
        .join("assets")
}

pub fn xdg_hicolor_icon_paths() -> Vec<PathBuf> {
    let base = dirs::data_dir()
        .or_else(|| dirs::home_dir().map(|h| h.join(".local").join("share")))
        .unwrap_or_else(|| PathBuf::from("."));
    vec![
        base.join("icons/hicolor/128x128/apps/handshaker-linux.png"),
        base.join("icons/hicolor/256x256/apps/handshaker-linux.png"),
    ]
}

pub fn now_revision() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(1)
}

pub fn empty_status(assets_dir: &Path) -> AssetPackStatusDto {
    let launcher_installed = xdg_hicolor_icon_paths().iter().any(|p| p.is_file());
    AssetPackStatusDto {
        has_assets: false,
        assets_dir: assets_dir.to_string_lossy().into_owned(),
        source_kind: None,
        source_label: None,
        imported_at: None,
        revision: 0,
        counts: AssetPackCountsDto::default(),
        total_bytes: 0,
        matched_slots: 0,
        total_slots: total_known_slots(),
        launcher_icon_installed: launcher_installed,
        slots: HashMap::new(),
    }
}

pub fn get_asset_pack_status_at(assets_dir: &Path, bridge: &MediaBridge) -> AssetPackStatusDto {
    let manifest_path = assets_dir.join(MANIFEST_FILE_NAME);
    let Ok(raw) = fs::read_to_string(&manifest_path) else {
        return empty_status(assets_dir);
    };
    let Ok(manifest) = serde_json::from_str::<AssetManifest>(&raw) else {
        return empty_status(assets_dir);
    };

    let rel_slots = if !manifest.slots.is_empty() {
        manifest.slots.clone()
    } else {
        // Backward compatibility for schema_version 1 manifests created by extract_assets.py.
        build_slot_map(&manifest.assets)
    };

    let mut urls = HashMap::new();
    let rev = if manifest.revision > 0 {
        manifest.revision
    } else {
        1
    };
    for (slot, rel_path) in &rel_slots {
        if assets_dir.join(rel_path).is_file() {
            urls.insert(slot.clone(), bridge.asset_url(rel_path, rev));
        }
    }

    let matched_slots = urls.len();
    let total_bytes = if manifest.total_bytes > 0 {
        manifest.total_bytes
    } else {
        manifest.assets.iter().map(|a| a.size_bytes).sum()
    };
    let counts = if manifest.counts.total > 0 {
        manifest.counts.clone()
    } else {
        compute_counts(&manifest.assets)
    };
    let launcher_icon_installed =
        manifest.launcher_icon_installed || xdg_hicolor_icon_paths().iter().any(|p| p.is_file());

    AssetPackStatusDto {
        has_assets: counts.total > 0 || !urls.is_empty(),
        assets_dir: assets_dir.to_string_lossy().into_owned(),
        source_kind: manifest
            .source_kind
            .or_else(|| Some("external_manifest".to_owned())),
        source_label: manifest.source_label,
        imported_at: manifest.imported_at.or_else(|| {
            (!manifest.generated_at.is_empty()).then_some(manifest.generated_at)
        }),
        revision: rev,
        counts,
        total_bytes,
        matched_slots,
        total_slots: total_known_slots(),
        launcher_icon_installed,
        slots: urls,
    }
}

pub fn compute_counts(assets: &[AssetManifestEntry]) -> AssetPackCountsDto {
    let images = assets.iter().filter(|a| a.category == "images").count();
    let sounds = assets.iter().filter(|a| a.category == "sounds").count();
    let icons = assets.iter().filter(|a| a.category == "icons").count();
    AssetPackCountsDto {
        images,
        sounds,
        icons,
        total: assets.len(),
    }
}

pub fn build_slot_map(assets: &[AssetManifestEntry]) -> HashMap<String, String> {
    let mut exact_lookup: HashMap<String, &str> = HashMap::new();
    for &(stem, slot) in EXACT_STEM_SLOTS {
        exact_lookup.insert(stem.to_lowercase(), slot);
    }

    let mut slots: HashMap<String, String> = HashMap::new();

    // Pass 1: exact stem matches against original filename (prioritizing `Contents/Resources/`
    // over plugin sub-resources, and PNG/WAV converted assets over raw `.icns`/`.aif`).
    let mut sorted_entries: Vec<&AssetManifestEntry> = assets.iter().collect();
    sorted_entries.sort_by_key(|a| {
        let in_main_res = a.relative_source.contains("Contents/Resources/")
            && !a.relative_source.contains("PlugIns/")
            && !a.relative_source.contains("Frameworks/");
        let web_ready = matches!(a.category.as_str(), "images" | "sounds");
        let is_top_level = !a.relative_source.contains('/')
            || a.relative_source
                .split("Contents/Resources/")
                .nth(1)
                .is_some_and(|rest| !rest.contains('/'));
        (
            if in_main_res { 0 } else { 1 },
            if is_top_level { 0 } else { 1 },
            if web_ready { 0 } else { 1 },
            a.relative_source.len(),
        )
    });

    for entry in &sorted_entries {
        if !matches!(entry.category.as_str(), "images" | "sounds") {
            continue;
        }
        let orig_stem = Path::new(&entry.relative_source)
            .file_stem()
            .map(|s| s.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        let orig_stem_clean = strip_density_suffix(&orig_stem);

        if let Some(&slot) = exact_lookup
            .get(&orig_stem)
            .or_else(|| exact_lookup.get(orig_stem_clean))
        {
            if is_compatible_category(slot, &entry.category) {
                slots
                    .entry(slot.to_owned())
                    .or_insert_with(|| format!("{}/{}", entry.category, entry.filename));
            }
        }
    }

    // Pass 2: alias slots sharing the same asset file.
    for &(src, dst) in ALIAS_SLOTS {
        if !slots.contains_key(dst) {
            if let Some(val) = slots.get(src).cloned() {
                slots.insert(dst.to_owned(), val);
            }
        }
    }

    // Pass 3: fallback fuzzy matches for Android APK / Windows / custom folders.
    for entry in &sorted_entries {
        if !matches!(entry.category.as_str(), "images" | "sounds") {
            continue;
        }
        let lower_src = entry.relative_source.to_lowercase();
        let stem = Path::new(&entry.relative_source)
            .file_stem()
            .map(|s| s.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        let rel_path = format!("{}/{}", entry.category, entry.filename);

        if entry.category == "images" {
            if !slots.contains_key("appIcon")
                && (stem == "ic_launcher"
                    || stem == "ic_launcher_custom"
                    || stem.contains("appicon")
                    || (lower_src.contains("handshaker") && stem.contains("icon")))
            {
                slots.insert("appIcon".to_owned(), rel_path.clone());
            }
            if !slots.contains_key("welcomeWifi") && stem == "landing_page_icon_wifi" {
                slots.insert("welcomeWifi".to_owned(), rel_path.clone());
            }
            if !slots.contains_key("welcomeUsb") && stem == "landing_page_icon_usb" {
                slots.insert("welcomeUsb".to_owned(), rel_path.clone());
            }
            if !slots.contains_key("welcomeRadar") && stem == "landing_page_icon_radar" {
                slots.insert("welcomeRadar".to_owned(), rel_path.clone());
            }
            if !slots.contains_key("wifiPhone") && stem == "common_phone" {
                slots.insert("wifiPhone".to_owned(), rel_path.clone());
            }
        } else if entry.category == "sounds"
            && !slots.contains_key("soundConnect")
            && (stem == "beep" || stem.contains("connect"))
        {
            slots.insert("soundConnect".to_owned(), rel_path);
        }
    }

    slots
}

fn is_compatible_category(slot: &str, category: &str) -> bool {
    if slot.starts_with("sound") {
        category == "sounds"
    } else {
        category == "images"
    }
}

fn strip_density_suffix(stem: &str) -> &str {
    stem.strip_suffix("@2x")
        .or_else(|| stem.strip_suffix("@3x"))
        .or_else(|| stem.strip_suffix("@1x"))
        .unwrap_or(stem)
}

pub fn sanitize_output_stem(raw_stem: &str, sha256: &str) -> String {
    let mut clean = String::with_capacity(raw_stem.len());
    let mut had_non_ascii = false;
    for ch in raw_stem.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') {
            clean.push(ch);
        } else {
            had_non_ascii = true;
            if !clean.ends_with('_') {
                clean.push('_');
            }
        }
    }
    let trimmed = clean.trim_matches(|c| c == '.' || c == '_');
    let short_hash = &sha256[..8.min(sha256.len())];
    if trimmed.is_empty() {
        format!("asset_{short_hash}")
    } else if had_non_ascii {
        format!("{trimmed}_{short_hash}")
    } else {
        trimmed.to_owned()
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// Convert a multi-page macOS `.tiff`/`.tif` into PNG bytes, selecting the highest-resolution
/// page (so `@2x` Retina pages are preferred over `@1x`).
pub fn convert_tiff_highest_res_to_png(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let mut decoder =
        Decoder::new(Cursor::new(bytes)).map_err(|e| format!("TIFF open failed: {e}"))?;

    let mut best_pixels: u64 = 0;
    let mut best_dims: (u32, u32) = (0, 0);
    let mut best_color = ColorType::RGBA(8);
    let mut best_data: Option<DecodingResult> = None;

    loop {
        let dims = decoder
            .dimensions()
            .map_err(|e| format!("TIFF dimensions failed: {e}"))?;
        let area = u64::from(dims.0) * u64::from(dims.1);
        if area > 0 && area >= best_pixels {
            if let Ok(color) = decoder.colortype() {
                if let Ok(result) = decoder.read_image() {
                    best_pixels = area;
                    best_dims = dims;
                    best_color = color;
                    best_data = Some(result);
                }
            }
        }
        match decoder.more_images() {
            true => {
                if decoder.next_image().is_err() {
                    break;
                }
            }
            false => break,
        }
    }

    let (w, h) = best_dims;
    let data = best_data.ok_or_else(|| "TIFF contained no decodable image pages".to_owned())?;
    let samples_u8: Vec<u8> = match data {
        DecodingResult::U8(v) => v,
        DecodingResult::U16(v) => v.into_iter().map(|x| (x >> 8) as u8).collect(),
        DecodingResult::F32(v) => v
            .into_iter()
            .map(|x| (x.clamp(0.0, 1.0) * 255.0).round() as u8)
            .collect(),
        DecodingResult::F64(v) => v
            .into_iter()
            .map(|x| (x.clamp(0.0, 1.0) * 255.0).round() as u8)
            .collect(),
        other => {
            return Err(format!("Unsupported TIFF sample format: {other:?}"));
        }
    };

    let pixel_count = (w as usize)
        .checked_mul(h as usize)
        .ok_or_else(|| "TIFF dimensions overflow".to_owned())?;

    let (png_color, encoded_pixels): (png::ColorType, Vec<u8>) = match best_color {
        ColorType::RGBA(_) | ColorType::Multiband { num_samples: 4, .. }
            if samples_u8.len() >= pixel_count * 4 =>
        {
            (png::ColorType::Rgba, samples_u8[..pixel_count * 4].to_vec())
        }
        ColorType::RGB(_) | ColorType::Multiband { num_samples: 3, .. }
            if samples_u8.len() >= pixel_count * 3 =>
        {
            (png::ColorType::Rgb, samples_u8[..pixel_count * 3].to_vec())
        }
        ColorType::GrayA(_) | ColorType::Multiband { num_samples: 2, .. }
            if samples_u8.len() >= pixel_count * 2 =>
        {
            (
                png::ColorType::GrayscaleAlpha,
                samples_u8[..pixel_count * 2].to_vec(),
            )
        }
        ColorType::Gray(_) | ColorType::Multiband { num_samples: 1, .. }
            if samples_u8.len() >= pixel_count =>
        {
            (
                png::ColorType::Grayscale,
                samples_u8[..pixel_count].to_vec(),
            )
        }
        ColorType::CMYK(_) if samples_u8.len() >= pixel_count * 4 => {
            let mut rgb = Vec::with_capacity(pixel_count * 3);
            for chunk in samples_u8[..pixel_count * 4].as_chunks::<4>().0 {
                let (c, m, y, k) = (
                    chunk[0] as f32 / 255.0,
                    chunk[1] as f32 / 255.0,
                    chunk[2] as f32 / 255.0,
                    chunk[3] as f32 / 255.0,
                );
                rgb.push((((1.0 - c) * (1.0 - k)) * 255.0).round() as u8);
                rgb.push((((1.0 - m) * (1.0 - k)) * 255.0).round() as u8);
                rgb.push((((1.0 - y) * (1.0 - k)) * 255.0).round() as u8);
            }
            (png::ColorType::Rgb, rgb)
        }
        other => return Err(format!("Unsupported TIFF color layout: {other:?}")),
    };

    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, w, h);
        encoder.set_color(png_color);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder
            .write_header()
            .map_err(|e| format!("PNG header failed: {e}"))?;
        writer
            .write_image_data(&encoded_pixels)
            .map_err(|e| format!("PNG encode failed: {e}"))?;
    }
    Ok(out)
}

/// Extract the largest embedded PNG icon from an Apple `.icns` container.
pub fn extract_png_from_icns(bytes: &[u8]) -> Option<Vec<u8>> {
    const PNG_MAGIC: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    if bytes.len() < 8 || &bytes[0..4] != b"icns" {
        return None;
    }
    let total_len = u32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
    let end = total_len.min(bytes.len());
    let mut offset = 8usize;

    let mut best: Option<(u8, usize, &[u8])> = None;
    while offset + 8 <= end {
        let tag = &bytes[offset..offset + 4];
        let chunk_len = u32::from_be_bytes([
            bytes[offset + 4],
            bytes[offset + 5],
            bytes[offset + 6],
            bytes[offset + 7],
        ]) as usize;
        if chunk_len < 8 || offset + chunk_len > end {
            break;
        }
        let payload = &bytes[offset + 8..offset + chunk_len];
        let priority = match tag {
            b"ic10" => 8, // 1024 / 512@2x
            b"ic09" => 7, // 512
            b"ic14" => 6, // 256@2x
            b"ic08" => 5, // 256
            b"ic13" => 4, // 128@2x
            b"ic07" => 3, // 128
            b"ic12" => 2, // 32@2x
            b"ic11" => 1, // 16@2x
            _ => 0,
        };
        if priority > 0 && payload.len() >= PNG_MAGIC.len() && &payload[..8] == PNG_MAGIC {
            let replace = match best {
                None => true,
                Some((bp, bl, _)) => priority > bp || (priority == bp && payload.len() > bl),
            };
            if replace {
                best = Some((priority, payload.len(), payload));
            }
        }
        offset += chunk_len;
    }
    best.map(|(_, _, p)| p.to_vec())
}

/// Convert uncompressed big-endian PCM `.aif`/`.aiff` audio into standard little-endian `.wav`.
pub fn convert_aiff_pcm_to_wav(bytes: &[u8]) -> Option<Vec<u8>> {
    if bytes.len() < 12 || &bytes[0..4] != b"FORM" || &bytes[8..12] != b"AIFF" {
        return None;
    }
    let form_end = (u32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize)
        .checked_add(8)?
        .min(bytes.len());

    let mut channels: u16 = 0;
    let mut num_frames: u32 = 0;
    let mut bits_per_sample: u16 = 0;
    let mut sample_rate: u32 = 0;
    let mut ssnd_pcm: Option<&[u8]> = None;

    let mut pos = 12usize;
    while pos + 8 <= form_end {
        let id = &bytes[pos..pos + 4];
        let size =
            u32::from_be_bytes([bytes[pos + 4], bytes[pos + 5], bytes[pos + 6], bytes[pos + 7]])
                as usize;
        let data_start = pos + 8;
        let data_end = data_start.checked_add(size)?;
        if data_end > bytes.len() {
            break;
        }
        let payload = &bytes[data_start..data_end];
        if id == b"COMM" && payload.len() >= 18 {
            channels = u16::from_be_bytes([payload[0], payload[1]]);
            num_frames = u32::from_be_bytes([payload[2], payload[3], payload[4], payload[5]]);
            bits_per_sample = u16::from_be_bytes([payload[6], payload[7]]);
            sample_rate = parse_ieee_extended_80(&payload[8..18])?;
        } else if id == b"SSND" && payload.len() >= 8 {
            let offset =
                u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]) as usize;
            let start = 8usize.checked_add(offset)?;
            if start <= payload.len() {
                ssnd_pcm = Some(&payload[start..]);
            }
        }
        pos = data_end + (size & 1);
    }

    if channels == 0 || sample_rate == 0 || !matches!(bits_per_sample, 8 | 16 | 24) {
        return None;
    }
    let raw_pcm = ssnd_pcm?;
    let bytes_per_sample = (bits_per_sample / 8) as usize;
    let expected_len = (num_frames as usize)
        .checked_mul(channels as usize)?
        .checked_mul(bytes_per_sample)?;
    if raw_pcm.len() < expected_len || expected_len == 0 {
        return None;
    }
    let src = &raw_pcm[..expected_len];

    let mut le_pcm = Vec::with_capacity(expected_len);
    match bits_per_sample {
        8 => {
            // AIFF 8-bit is signed; WAV 8-bit is unsigned.
            for &b in src {
                le_pcm.push(b.wrapping_add(128));
            }
        }
        16 => {
            for ch in src.as_chunks::<2>().0 {
                le_pcm.push(ch[1]);
                le_pcm.push(ch[0]);
            }
        }
        24 => {
            for ch in src.as_chunks::<3>().0 {
                le_pcm.push(ch[2]);
                le_pcm.push(ch[1]);
                le_pcm.push(ch[0]);
            }
        }
        _ => return None,
    }

    let data_len = le_pcm.len() as u32;
    let byte_rate = sample_rate * u32::from(channels) * u32::from(bits_per_sample / 8);
    let block_align = channels * (bits_per_sample / 8);

    let mut wav = Vec::with_capacity(44 + le_pcm.len());
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36u32 + data_len).to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&channels.to_le_bytes());
    wav.extend_from_slice(&sample_rate.to_le_bytes());
    wav.extend_from_slice(&byte_rate.to_le_bytes());
    wav.extend_from_slice(&block_align.to_le_bytes());
    wav.extend_from_slice(&bits_per_sample.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_len.to_le_bytes());
    wav.extend_from_slice(&le_pcm);
    Some(wav)
}

fn parse_ieee_extended_80(bytes: &[u8]) -> Option<u32> {
    if bytes.len() < 10 {
        return None;
    }
    let sign = (bytes[0] & 0x80) != 0;
    if sign {
        return None;
    }
    let exp = (((bytes[0] & 0x7f) as i32) << 8) | (bytes[1] as i32);
    let mantissa = u64::from_be_bytes([
        bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7], bytes[8], bytes[9],
    ]);
    if exp == 0 && mantissa == 0 {
        return None;
    }
    let f = (mantissa as f64) * 2.0_f64.powi(exp - 16383 - 63);
    if f.is_finite() && (8000.0..=192000.0).contains(&f) {
        Some(f.round() as u32)
    } else {
        None
    }
}

pub async fn download_package<F>(
    url: &str,
    expected_sha256: Option<&str>,
    dest_file: &Path,
    cancel: &CancellationToken,
    mut on_progress: F,
) -> Result<String, String>
where
    F: FnMut(AssetImportProgressDto),
{
    if !url.starts_with("https://") {
        return Err("Refusing non-HTTPS download URL".to_owned());
    }
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(30))
        .user_agent(concat!("handshaker-linux/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| format!("Failed creating HTTP client: {e}"))?;

    let resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| format!("Download request failed: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!("Download failed with HTTP {}", resp.status()));
    }

    let total_bytes = resp.content_length();
    if let Some(len) = total_bytes {
        if len > MAX_DOWNLOAD_BYTES {
            return Err(format!("Download exceeds safety limit ({len} bytes)"));
        }
    }

    let mut file = tokio::fs::File::create(dest_file)
        .await
        .map_err(|e| format!("Failed creating temp download file: {e}"))?;
    let mut hasher = Sha256::new();
    let mut downloaded: u64 = 0;
    let mut last_emit = Instant::now() - Duration::from_secs(1);

    on_progress(AssetImportProgressDto {
        stage: "downloading".to_owned(),
        downloaded_bytes: 0,
        total_bytes,
        processed_files: 0,
        total_files: 0,
        message: None,
    });

    let mut stream = resp.bytes_stream();
    while let Some(chunk_res) = stream.next().await {
        if cancel.is_cancelled() {
            drop(file);
            let _ = tokio::fs::remove_file(dest_file).await;
            return Err("CANCELLED".to_owned());
        }
        let chunk = chunk_res.map_err(|e| {
            let _ = std::fs::remove_file(dest_file);
            format!("Download stream error: {e}")
        })?;
        downloaded = downloaded.saturating_add(chunk.len() as u64);
        if downloaded > MAX_DOWNLOAD_BYTES {
            drop(file);
            let _ = tokio::fs::remove_file(dest_file).await;
            return Err("Download exceeded safety size limit".to_owned());
        }
        hasher.update(&chunk);
        file.write_all(&chunk).await.map_err(|e| {
            let _ = std::fs::remove_file(dest_file);
            format!("Failed writing temp download file: {e}")
        })?;
        if last_emit.elapsed() >= Duration::from_millis(120)
            || total_bytes.is_some_and(|t| downloaded >= t)
        {
            last_emit = Instant::now();
            on_progress(AssetImportProgressDto {
                stage: "downloading".to_owned(),
                downloaded_bytes: downloaded,
                total_bytes,
                processed_files: 0,
                total_files: 0,
                message: None,
            });
        }
    }
    file.flush()
        .await
        .map_err(|e| format!("Failed flushing temp download file: {e}"))?;
    drop(file);

    on_progress(AssetImportProgressDto {
        stage: "verifying".to_owned(),
        downloaded_bytes: downloaded,
        total_bytes,
        processed_files: 0,
        total_files: 0,
        message: None,
    });

    let digest: String = hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if let Some(expected) = expected_sha256 {
        if !digest.eq_ignore_ascii_case(expected) {
            let _ = tokio::fs::remove_file(dest_file).await;
            return Err(format!(
                "SHA-256 verification failed: expected {expected}, got {digest}"
            ));
        }
    }
    Ok(digest)
}

fn find_program(names: &[&str]) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        for name in names {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

pub fn unpack_archive(archive_path: &Path, dest_dir: &Path) -> Result<(), String> {
    let ext = archive_path
        .extension()
        .map(|s| s.to_string_lossy().to_lowercase())
        .unwrap_or_default();

    if let Some(seven_z) = find_program(&["7z", "7zz"]) {
        let out = Command::new(seven_z)
            .arg("x")
            .arg("-y")
            .arg(format!("-o{}", dest_dir.display()))
            .arg(archive_path)
            .output()
            .map_err(|e| format!("Failed launching 7z: {e}"))?;
        if out.status.success() {
            return Ok(());
        }
        let err = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        return Err(format!(
            "7z failed unpacking {}: {}",
            archive_path.file_name().unwrap_or_default().to_string_lossy(),
            if err.is_empty() { stdout } else { err }
        ));
    }

    if matches!(ext.as_str(), "zip" | "apk" | "tar" | "gz" | "tgz" | "bz2" | "xz" | "dmg") {
        if let Some(bsdtar) = find_program(&["bsdtar"]) {
            let out = Command::new(bsdtar)
                .arg("-xf")
                .arg(archive_path)
                .arg("-C")
                .arg(dest_dir)
                .output()
                .map_err(|e| format!("Failed launching bsdtar: {e}"))?;
            if out.status.success() {
                return Ok(());
            }
        }
    }

    if matches!(ext.as_str(), "zip" | "apk") {
        if let Some(unzip) = find_program(&["unzip"]) {
            let out = Command::new(unzip)
                .arg("-q")
                .arg("-o")
                .arg(archive_path)
                .arg("-d")
                .arg(dest_dir)
                .output()
                .map_err(|e| format!("Failed launching unzip: {e}"))?;
            if out.status.success() {
                return Ok(());
            }
        }
    }

    if ext == "exe" {
        if let Some(inno) = find_program(&["innoextract"]) {
            let out = Command::new(inno)
                .arg("-d")
                .arg(dest_dir)
                .arg(archive_path)
                .output()
                .map_err(|e| format!("Failed launching innoextract: {e}"))?;
            if out.status.success() {
                return Ok(());
            }
        }
    }

    Err("MISSING_EXTRACTOR:7z".to_owned())
}

fn find_scan_root(unpacked_root: &Path) -> PathBuf {
    let direct_app_res = unpacked_root.join("Contents").join("Resources");
    if direct_app_res.is_dir() {
        return direct_app_res;
    }
    let dmg_app_res = unpacked_root
        .join("HandShaker")
        .join("HandShaker.app")
        .join("Contents")
        .join("Resources");
    if dmg_app_res.is_dir() {
        return dmg_app_res;
    }
    // Check shallowly for any `*.app/Contents/Resources` inside unpacked archive.
    if let Ok(entries) = fs::read_dir(unpacked_root) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                let name = p.file_name().unwrap_or_default().to_string_lossy();
                if name.ends_with(".app") {
                    let res = p.join("Contents").join("Resources");
                    if res.is_dir() {
                        return res;
                    }
                }
                if let Ok(sub) = fs::read_dir(&p) {
                    for s in sub.flatten() {
                        let sp = s.path();
                        let sname = sp.file_name().unwrap_or_default().to_string_lossy();
                        if sp.is_dir() && sname.ends_with(".app") {
                            let res = sp.join("Contents").join("Resources");
                            if res.is_dir() {
                                return res;
                            }
                        }
                    }
                }
            }
        }
    }
    unpacked_root.to_path_buf()
}

fn collect_safe_files(root: &Path) -> Vec<PathBuf> {
    let Ok(root_canon) = fs::canonicalize(root) else {
        return Vec::new();
    };
    let mut stack = vec![root_canon.clone()];
    let mut files = Vec::new();

    while let Some(dir) = stack.pop() {
        let Ok(rd) = fs::read_dir(&dir) else {
            continue;
        };
        let mut children: Vec<_> = rd.flatten().collect();
        children.sort_by_key(|e| e.file_name());
        for entry in children {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            }
            let path = entry.path();
            let Ok(canon) = fs::canonicalize(&path) else {
                continue;
            };
            if !canon.starts_with(&root_canon) {
                continue;
            }
            if ft.is_dir() {
                // Skip irrelevant macOS metadata / localization / plugins / frameworks subtrees
                let name = entry.file_name().to_string_lossy().to_lowercase();
                if matches!(
                    name.as_str(),
                    ".fseventsd" | ".hfsp" | "[hfs+ private data]" | "_codesignature" | "frameworks"
                ) {
                    continue;
                }
                stack.push(canon);
            } else if ft.is_file() {
                files.push(canon);
            }
        }
    }
    files
}

fn is_supported_ext(path: &Path) -> bool {
    let ext = path
        .extension()
        .map(|s| s.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    matches!(
        ext.as_str(),
        "png" | "jpg" | "jpeg" | "webp" | "svg" | "tiff" | "tif" | "icns" | "car" | "wav" | "mp3" | "ogg" | "m4a" | "aif" | "aiff"
    )
}

const MAX_LZVN_DECODED_BYTES: usize = 32 * 1024 * 1024;

/// Decode Apple LZVN compressed byte stream (used inside CoreUI `Assets.car` `MLEC` payloads).
fn lzvn_decode(src: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut i = 0usize;
    let mut d = 0usize;

    let copy_literals = |src: &[u8], i: &mut usize, out: &mut Vec<u8>, len: usize| -> Result<(), String> {
        let end = i.checked_add(len).ok_or_else(|| "LZVN literal overflow".to_owned())?;
        if end > src.len() {
            return Err("LZVN literal truncated".to_owned());
        }
        if out.len().saturating_add(len) > MAX_LZVN_DECODED_BYTES {
            return Err("LZVN output exceeds safety limit".to_owned());
        }
        out.extend_from_slice(&src[*i..end]);
        *i = end;
        Ok(())
    };

    let copy_match = |out: &mut Vec<u8>, dist: usize, len: usize| -> Result<(), String> {
        if dist == 0 || dist > out.len() {
            return Err("LZVN match distance out of range".to_owned());
        }
        if out.len().saturating_add(len) > MAX_LZVN_DECODED_BYTES {
            return Err("LZVN output exceeds safety limit".to_owned());
        }
        for _ in 0..len {
            let b = out[out.len() - dist];
            out.push(b);
        }
        Ok(())
    };

    while i < src.len() {
        let op = src[i];
        i += 1;
        if op == 0x06 {
            // EOS
            break;
        } else if op == 0x0E || op == 0x16 {
            // NOP
            continue;
        } else if op == 0xE0 {
            // lrg_l: large literal
            if i >= src.len() {
                return Err("LZVN lrg_l truncated".to_owned());
            }
            let l = (src[i] as usize) + 16;
            i += 1;
            copy_literals(src, &mut i, &mut out, l)?;
        } else if (op & 0xF0) == 0xE0 {
            // sml_l: small literal
            let l = (op & 0x0F) as usize;
            copy_literals(src, &mut i, &mut out, l)?;
        } else if op == 0xF0 {
            // lrg_m: large match (prev dist)
            if i >= src.len() {
                return Err("LZVN lrg_m truncated".to_owned());
            }
            let m = (src[i] as usize) + 16;
            i += 1;
            copy_match(&mut out, d, m)?;
        } else if (op & 0xF0) == 0xF0 {
            // sml_m: small match (prev dist)
            let m = (op & 0x0F) as usize;
            copy_match(&mut out, d, m)?;
        } else if (op & 0xE0) == 0xA0 {
            // med_d: medium distance
            if i + 2 > src.len() {
                return Err("LZVN med_d truncated".to_owned());
            }
            let b1 = src[i];
            let b2 = src[i + 1];
            i += 2;
            let l = ((op & 0x18) >> 3) as usize;
            let m = ((((op & 0x07) << 2) | (b1 & 0x03)) as usize) + 3;
            d = ((b2 as usize) << 6) | ((b1 as usize) >> 2);
            copy_literals(src, &mut i, &mut out, l)?;
            copy_match(&mut out, d, m)?;
        } else if (op & 0x07) == 0x07 {
            // lrg_d: large distance
            if i + 2 > src.len() {
                return Err("LZVN lrg_d truncated".to_owned());
            }
            let l = ((op & 0xC0) >> 6) as usize;
            let m = (((op & 0x38) >> 3) as usize) + 3;
            d = u16::from_le_bytes([src[i], src[i + 1]]) as usize;
            i += 2;
            copy_literals(src, &mut i, &mut out, l)?;
            copy_match(&mut out, d, m)?;
        } else if (op & 0x07) == 0x06 {
            // pre_d: previous distance
            let l = ((op & 0xC0) >> 6) as usize;
            let m = (((op & 0x38) >> 3) as usize) + 3;
            copy_literals(src, &mut i, &mut out, l)?;
            copy_match(&mut out, d, m)?;
        } else {
            // sml_d: small distance
            if i >= src.len() {
                return Err("LZVN sml_d truncated".to_owned());
            }
            let b1 = src[i];
            i += 1;
            let l = ((op & 0xC0) >> 6) as usize;
            let m = (((op & 0x38) >> 3) as usize) + 3;
            d = (((op & 0x07) as usize) << 8) | (b1 as usize);
            copy_literals(src, &mut i, &mut out, l)?;
            copy_match(&mut out, d, m)?;
        }
    }
    Ok(out)
}

fn read_u32_be(data: &[u8], off: usize) -> Option<u32> {
    let slice = data.get(off..off.checked_add(4)?)?;
    Some(u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_u16_be(data: &[u8], off: usize) -> Option<u16> {
    let slice = data.get(off..off.checked_add(2)?)?;
    Some(u16::from_be_bytes([slice[0], slice[1]]))
}

fn read_u32_le(data: &[u8], off: usize) -> Option<u32> {
    let slice = data.get(off..off.checked_add(4)?)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn decode_car_celm(rendition: &[u8]) -> Option<Vec<u8>> {
    let rel_idx = rendition.get(168..)?.windows(4).position(|w| w == b"MLEC")?;
    let idx = 168 + rel_idx;
    let _celm_ver = read_u32_le(rendition, idx + 4)?;
    let comp = read_u32_le(rendition, idx + 8)?;
    let length = read_u32_le(rendition, idx + 12)? as usize;
    let payload = rendition.get(idx + 16..)?;

    match comp {
        0 => payload.get(..length).map(<[u8]>::to_vec),
        3 => {
            if payload.starts_with(b"KCBC") {
                let mut out = Vec::new();
                let mut p = 0usize;
                for _ in 0..length {
                    if payload.get(p..p + 4) == Some(b"KCBC") {
                        p = p.checked_add(12)?;
                    }
                    let _chunk_rows = read_u32_le(payload, p)?;
                    let clen = read_u32_le(payload, p + 4)? as usize;
                    p = p.checked_add(8)?;
                    let chunk = payload.get(p..p.checked_add(clen)?)?;
                    let decoded = lzvn_decode(chunk).ok()?;
                    if out.len().saturating_add(decoded.len()) > MAX_LZVN_DECODED_BYTES {
                        return None;
                    }
                    out.extend_from_slice(&decoded);
                    p = p.checked_add(clen)?;
                }
                Some(out)
            } else {
                let chunk = payload.get(..length)?;
                lzvn_decode(chunk).ok()
            }
        }
        _ => None,
    }
}

fn crop_bgra_rect(
    raw: &[u8],
    w: u32,
    h: u32,
    x0: u32,
    y0: u32,
    cw: u32,
    ch: u32,
) -> Option<Vec<u8>> {
    if w == 0 || h == 0 || cw == 0 || ch == 0 {
        return None;
    }
    if x0.checked_add(cw)? > w || y0.checked_add(ch)? > h {
        return None;
    }
    let height = h as usize;
    if !raw.len().is_multiple_of(height) {
        return None;
    }
    let bpr = raw.len() / height;
    let src_row_min = (w as usize).checked_mul(4)?;
    if bpr < src_row_min {
        return None;
    }
    let dst_row_bytes = (cw as usize).checked_mul(4)?;
    let mut out = vec![0u8; dst_row_bytes.checked_mul(ch as usize)?];
    let x_byte = (x0 as usize).checked_mul(4)?;
    for row in 0..(ch as usize) {
        let src_start = ((y0 as usize) + row) * bpr + x_byte;
        let dst_start = row * dst_row_bytes;
        out[dst_start..dst_start + dst_row_bytes]
            .copy_from_slice(&raw[src_start..src_start + dst_row_bytes]);
    }
    Some(out)
}

fn encode_bgra_premul_to_png(raw: &[u8], w: u32, h: u32) -> Result<Vec<u8>, String> {
    if w == 0 || h == 0 {
        return Err("Empty CAR image dimensions".to_owned());
    }
    let width = w as usize;
    let height = h as usize;
    let row_bytes = width
        .checked_mul(4)
        .ok_or_else(|| "CAR image width overflow".to_owned())?;
    if !raw.len().is_multiple_of(height) {
        return Err("CAR buffer not divisible by height".to_owned());
    }
    let bpr = raw.len() / height;
    if bpr < row_bytes {
        return Err("CAR buffer stride smaller than width".to_owned());
    }

    let mut rgba = vec![0u8; row_bytes * height];
    for y in 0..height {
        let src_row = &raw[y * bpr..y * bpr + row_bytes];
        let dst_row = &mut rgba[y * row_bytes..(y + 1) * row_bytes];
        for x in 0..width {
            let o = x * 4;
            let b = src_row[o];
            let g = src_row[o + 1];
            let r = src_row[o + 2];
            let a = src_row[o + 3];
            if a == 0 {
                continue;
            } else if a == 255 {
                dst_row[o] = r;
                dst_row[o + 1] = g;
                dst_row[o + 2] = b;
                dst_row[o + 3] = 255;
            } else {
                let au = u32::from(a);
                dst_row[o] = ((u32::from(r) * 255 + au / 2) / au).min(255) as u8;
                dst_row[o + 1] = ((u32::from(g) * 255 + au / 2) / au).min(255) as u8;
                dst_row[o + 2] = ((u32::from(b) * 255 + au / 2) / au).min(255) as u8;
                dst_row[o + 3] = a;
            }
        }
    }

    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, w, h);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder
            .write_header()
            .map_err(|e| format!("CAR PNG header failed: {e}"))?;
        writer
            .write_image_data(&rgba)
            .map_err(|e| format!("CAR PNG encode failed: {e}"))?;
    }
    Ok(out)
}

/// Extract highest-resolution PNG renditions from an Apple CoreUI `Assets.car` (`BOMStore`).
pub fn extract_pngs_from_car(bytes: &[u8]) -> Result<Vec<(String, Vec<u8>)>, String> {
    if bytes.len() < 32 || &bytes[0..8] != b"BOMStore" {
        return Err("Not a valid BOMStore Assets.car file".to_owned());
    }
    let index_offset = read_u32_be(bytes, 16).ok_or("CAR header truncated")? as usize;
    let vars_offset = read_u32_be(bytes, 24).ok_or("CAR header truncated")? as usize;

    let num_index = read_u32_be(bytes, index_offset).ok_or("CAR block index truncated")? as usize;
    let mut blocks: Vec<(usize, usize)> = Vec::with_capacity(num_index);
    for i in 0..num_index {
        let entry_off = index_offset + 4 + i * 8;
        let addr = read_u32_be(bytes, entry_off).ok_or("CAR block entry truncated")? as usize;
        let len = read_u32_be(bytes, entry_off + 4).ok_or("CAR block entry truncated")? as usize;
        blocks.push((addr, len));
    }

    let read_block = |idx: usize| -> Option<&[u8]> {
        let &(addr, len) = blocks.get(idx)?;
        bytes.get(addr..addr.checked_add(len)?)
    };

    let vcount = read_u32_be(bytes, vars_offset).ok_or("CAR vars truncated")? as usize;
    let mut pos = vars_offset + 4;
    let mut renditions_var: Option<usize> = None;
    for _ in 0..vcount {
        let bidx = read_u32_be(bytes, pos).ok_or("CAR var entry truncated")? as usize;
        let nlen = *bytes.get(pos + 4).ok_or("CAR var name len truncated")? as usize;
        let name_bytes = bytes
            .get(pos + 5..pos + 5 + nlen)
            .ok_or("CAR var name truncated")?;
        if name_bytes == b"RENDITIONS" {
            renditions_var = Some(bidx);
        }
        pos += 5 + nlen;
    }

    let Some(rend_idx) = renditions_var else {
        return Err("Assets.car missing RENDITIONS tree".to_owned());
    };
    let tree_hdr = read_block(rend_idx).ok_or("CAR RENDITIONS block out of range")?;
    if tree_hdr.len() < 20 || &tree_hdr[0..4] != b"tree" {
        return Err("CAR RENDITIONS is not a BOMTree".to_owned());
    }
    let mut cur = read_u32_be(tree_hdr, 8).ok_or("CAR tree child truncated")? as usize;
    // Descend to leftmost leaf.
    let mut guard = 0usize;
    loop {
        if guard > 4096 {
            return Err("CAR tree depth limit exceeded".to_owned());
        }
        guard += 1;
        let blk = read_block(cur).ok_or("CAR tree node out of range")?;
        if blk.len() < 12 {
            return Err("CAR tree node truncated".to_owned());
        }
        let is_leaf = read_u16_be(blk, 0).ok_or("CAR leaf flag truncated")?;
        if is_leaf != 0 {
            break;
        }
        cur = read_u32_be(blk, 12).ok_or("CAR internal child truncated")? as usize;
    }

    let pfmt_bgra = u32::from_le_bytes(*b"BGRA");
    let mut best_by_stem: HashMap<String, (u64, String, Vec<u8>)> = HashMap::new();
    let mut leaf_guard = 0usize;

    while cur != 0 {
        if leaf_guard > 65536 {
            break;
        }
        leaf_guard += 1;
        let Some(blk) = read_block(cur) else { break };
        if blk.len() < 12 {
            break;
        }
        let count = read_u16_be(blk, 2).unwrap_or(0) as usize;
        let fwd = read_u32_be(blk, 4).unwrap_or(0) as usize;

        for i in 0..count {
            let Some(val_idx) = read_u32_be(blk, 12 + i * 8) else {
                continue;
            };
            let Some(v) = read_block(val_idx as usize) else {
                continue;
            };
            if v.len() < 184 || &v[0..4] != b"ISTC" {
                continue;
            }
            let (Some(w), Some(h), Some(pfmt)) =
                (read_u32_le(v, 12), read_u32_le(v, 16), read_u32_le(v, 24))
            else {
                continue;
            };
            if pfmt != pfmt_bgra || w == 0 || h == 0 {
                continue;
            }
            let name_slice = &v[40..168];
            let nul = name_slice
                .iter()
                .position(|&b| b == 0)
                .unwrap_or(name_slice.len());
            let Ok(raw_name) = std::str::from_utf8(&name_slice[..nul]) else {
                continue;
            };
            if raw_name.is_empty() {
                continue;
            }

            let Some(raw_pixels) = decode_car_celm(v) else {
                continue;
            };
            let name_no_ext = raw_name
                .strip_suffix(".png")
                .or_else(|| raw_name.strip_suffix(".PNG"))
                .unwrap_or(raw_name);
            let base_stem = strip_density_suffix(name_no_ext).to_owned();

            // Strip outer 80x54 toolbar button frame from `HandShaker_同步设置icon_norml_`
            // so only the centered metallic gear (`26x28` at `(28,14)..(54,42)`) is saved.
            let png_res = if base_stem == "HandShaker_同步设置icon_norml_" && w == 80 && h == 54 {
                match crop_bgra_rect(&raw_pixels, w, h, 26, 13, 30, 30) {
                    Some(cropped) => encode_bgra_premul_to_png(&cropped, 30, 30),
                    None => encode_bgra_premul_to_png(&raw_pixels, w, h),
                }
            } else {
                encode_bgra_premul_to_png(&raw_pixels, w, h)
            };
            let Ok(png_bytes) = png_res else {
                continue;
            };
            let area = u64::from(w) * u64::from(h);

            let replace = match best_by_stem.get(&base_stem) {
                None => true,
                Some((prev_area, _, _)) => area >= *prev_area,
            };
            if replace {
                let canonical_name = format!("{base_stem}.png");
                best_by_stem.insert(base_stem, (area, canonical_name, png_bytes));
            }
        }
        cur = fwd;
    }

    let mut out: Vec<(String, Vec<u8>)> = best_by_stem
        .into_values()
        .map(|(_, name, bytes)| (name, bytes))
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}

pub fn import_from_source_path<F>(
    source_path: &Path,
    assets_dir: &Path,
    source_kind: &str,
    source_label: &str,
    install_launcher_icon: bool,
    cancel: &CancellationToken,
    mut on_progress: F,
) -> Result<AssetManifest, String>
where
    F: FnMut(AssetImportProgressDto),
{
    if !source_path.exists() {
        return Err(format!("Source path does not exist: {}", source_path.display()));
    }

    let _tmp_guard;
    let scan_root = if source_path.is_dir() {
        _tmp_guard = None;
        find_scan_root(source_path)
    } else {
        on_progress(AssetImportProgressDto {
            stage: "extracting".to_owned(),
            downloaded_bytes: 0,
            total_bytes: None,
            processed_files: 0,
            total_files: 0,
            message: None,
        });
        let tmp = tempfile::Builder::new()
            .prefix("handshaker-assets-unpack-")
            .tempdir()
            .map_err(|e| format!("Failed creating temp unpack dir: {e}"))?;
        unpack_archive(source_path, tmp.path())?;
        if cancel.is_cancelled() {
            return Err("CANCELLED".to_owned());
        }
        let root = find_scan_root(tmp.path());
        _tmp_guard = Some(tmp);
        root
    };

    let scan_root_canon =
        fs::canonicalize(&scan_root).map_err(|e| format!("Failed reading scan root: {e}"))?;
    let candidates: Vec<PathBuf> = collect_safe_files(&scan_root_canon)
        .into_iter()
        .filter(|p| is_supported_ext(p))
        .collect();

    let total_files = candidates.len();
    if total_files == 0 {
        return Err("No supported image, icon, or sound assets found in package.".to_owned());
    }

    let parent_dir = assets_dir
        .parent()
        .ok_or_else(|| "Invalid assets directory path".to_owned())?;
    fs::create_dir_all(parent_dir)
        .map_err(|e| format!("Failed creating assets parent dir: {e}"))?;
    let staging_dir = parent_dir.join(format!("assets.staging.{}", Uuid::new_v4()));
    fs::create_dir_all(&staging_dir)
        .map_err(|e| format!("Failed creating staging dir: {e}"))?;

    let mut seen_hashes: HashSet<String> = HashSet::new();
    let mut used_names: HashMap<&str, HashSet<String>> = HashMap::new();
    used_names.insert("images", HashSet::new());
    used_names.insert("sounds", HashSet::new());
    used_names.insert("icons", HashSet::new());

    let mut entries: Vec<AssetManifestEntry> = Vec::new();
    let mut last_emit = Instant::now() - Duration::from_secs(1);

    for (idx, candidate) in candidates.iter().enumerate() {
        if cancel.is_cancelled() {
            let _ = fs::remove_dir_all(&staging_dir);
            return Err("CANCELLED".to_owned());
        }
        if last_emit.elapsed() >= Duration::from_millis(80) || idx + 1 == total_files {
            last_emit = Instant::now();
            on_progress(AssetImportProgressDto {
                stage: "converting".to_owned(),
                downloaded_bytes: 0,
                total_bytes: None,
                processed_files: idx + 1,
                total_files,
                message: None,
            });
        }

        let Ok(meta) = fs::metadata(candidate) else {
            continue;
        };
        let raw_len = meta.len();
        if !(MIN_ASSET_BYTES..=MAX_SINGLE_ASSET_BYTES).contains(&raw_len) {
            continue;
        }
        let Ok(raw_bytes) = fs::read(candidate) else {
            continue;
        };

        let ext = candidate
            .extension()
            .map(|s| s.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        let orig_stem = candidate
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "asset".to_owned());
        let rel_source = candidate
            .strip_prefix(&scan_root_canon)
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|_| candidate.file_name().unwrap_or_default().to_string_lossy().into_owned());

        let mut push_asset = |category: &'static str,
                              orig_stem: &str,
                              out_ext: &str,
                              rel_source: String,
                              out_bytes: Vec<u8>|
         -> Result<(), String> {
            let digest = sha256_hex(&out_bytes);
            if !seen_hashes.insert(digest.clone()) {
                return Ok(());
            }

            let safe_stem = sanitize_output_stem(orig_stem, &digest);
            let mut target_name = format!("{safe_stem}.{out_ext}");
            let name_set = used_names.get_mut(category).expect("category bucket");
            if name_set.contains(&target_name) {
                target_name = format!("{safe_stem}_{}.{out_ext}", &digest[..8]);
            }
            name_set.insert(target_name.clone());

            let cat_dir = staging_dir.join(category);
            fs::create_dir_all(&cat_dir)
                .map_err(|e| format!("Failed creating category dir: {e}"))?;
            let out_file = cat_dir.join(&target_name);
            fs::write(&out_file, &out_bytes)
                .map_err(|e| format!("Failed writing asset {}: {e}", out_file.display()))?;

            entries.push(AssetManifestEntry {
                category: category.to_owned(),
                filename: target_name,
                relative_source: rel_source,
                size_bytes: out_bytes.len() as u64,
                sha256: digest,
            });
            Ok(())
        };

        match ext.as_str() {
            "car" => match extract_pngs_from_car(&raw_bytes) {
                Ok(car_items) => {
                    for (rendition_name, png_bytes) in car_items {
                        let rstem = Path::new(&rendition_name)
                            .file_stem()
                            .map(|s| s.to_string_lossy().into_owned())
                            .unwrap_or_else(|| "car_asset".to_owned());
                        let car_rel = format!("{rel_source}/{rendition_name}");
                        push_asset("images", &rstem, "png", car_rel, png_bytes)?;
                    }
                }
                Err(e) => {
                    tracing::warn!("Skipping Assets.car {rel_source}: {e}");
                }
            },
            "tiff" | "tif" => match convert_tiff_highest_res_to_png(&raw_bytes) {
                Ok(png_bytes) => push_asset("images", &orig_stem, "png", rel_source, png_bytes)?,
                Err(e) => {
                    tracing::warn!("Skipping TIFF {rel_source}: {e}");
                }
            },
            "icns" => {
                if let Some(png_bytes) = extract_png_from_icns(&raw_bytes) {
                    push_asset("images", &orig_stem, "png", rel_source, png_bytes)?;
                }
            }
            "aif" | "aiff" => {
                if let Some(wav_bytes) = convert_aiff_pcm_to_wav(&raw_bytes) {
                    push_asset("sounds", &orig_stem, "wav", rel_source, wav_bytes)?;
                }
            }
            "png" | "jpg" | "jpeg" | "webp" | "svg" => {
                push_asset("images", &orig_stem, &ext, rel_source, raw_bytes)?;
            }
            "wav" | "mp3" | "ogg" | "m4a" => {
                push_asset("sounds", &orig_stem, &ext, rel_source, raw_bytes)?;
            }
            _ => {}
        }
    }

    if entries.is_empty() {
        let _ = fs::remove_dir_all(&staging_dir);
        return Err("No usable assets could be extracted from this package.".to_owned());
    }

    on_progress(AssetImportProgressDto {
        stage: "finalizing".to_owned(),
        downloaded_bytes: 0,
        total_bytes: None,
        processed_files: total_files,
        total_files,
        message: None,
    });

    let slots = build_slot_map(&entries);
    let counts = compute_counts(&entries);
    let total_bytes: u64 = entries.iter().map(|a| a.size_bytes).sum();
    let now_iso = Utc::now().to_rfc3339();
    let revision = now_revision();

    let mut launcher_icon_installed = false;
    if install_launcher_icon {
        if let Some(app_icon_rel) = slots.get("appIcon") {
            let src = staging_dir.join(app_icon_rel);
            if src.is_file() && app_icon_rel.to_lowercase().ends_with(".png") {
                launcher_icon_installed = install_hicolor_icon_from(&src).is_ok();
            }
        }
    }

    let manifest = AssetManifest {
        schema_version: 2,
        generated_at: now_iso.clone(),
        imported_at: Some(now_iso),
        revision,
        source_kind: Some(source_kind.to_owned()),
        source_label: Some(source_label.to_owned()),
        counts,
        total_bytes,
        launcher_icon_installed,
        slots,
        assets: entries,
    };

    let manifest_json = serde_json::to_string_pretty(&manifest)
        .map_err(|e| format!("Failed serializing manifest: {e}"))?;
    fs::write(staging_dir.join(MANIFEST_FILE_NAME), manifest_json)
        .map_err(|e| format!("Failed writing manifest: {e}"))?;

    // Atomic directory swap with backup rollback.
    let backup_dir = parent_dir.join(format!("assets.old.{}", Uuid::new_v4()));
    let had_old = assets_dir.exists();
    if had_old {
        fs::rename(assets_dir, &backup_dir)
            .map_err(|e| format!("Failed backing up previous assets: {e}"))?;
    }
    if let Err(e) = fs::rename(&staging_dir, assets_dir) {
        if had_old {
            let _ = fs::rename(&backup_dir, assets_dir);
        }
        let _ = fs::remove_dir_all(&staging_dir);
        return Err(format!("Failed activating imported assets: {e}"));
    }
    if had_old {
        let _ = fs::remove_dir_all(&backup_dir);
    }

    on_progress(AssetImportProgressDto {
        stage: "done".to_owned(),
        downloaded_bytes: 0,
        total_bytes: None,
        processed_files: total_files,
        total_files,
        message: None,
    });

    Ok(manifest)
}

fn install_hicolor_icon_from(src_png: &Path) -> Result<(), String> {
    for target in xdg_hicolor_icon_paths() {
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("Failed creating icon dir {}: {e}", parent.display()))?;
        }
        fs::copy(src_png, &target)
            .map_err(|e| format!("Failed copying launcher icon {}: {e}", target.display()))?;
    }
    refresh_icon_cache();
    Ok(())
}

pub fn remove_hicolor_icons() {
    for target in xdg_hicolor_icon_paths() {
        if target.is_file() {
            let _ = fs::remove_file(&target);
        }
    }
    refresh_icon_cache();
}

fn refresh_icon_cache() {
    if let Some(cache_cmd) = find_program(&["gtk-update-icon-cache"]) {
        if let Some(base) = dirs::data_dir() {
            let hicolor = base.join("icons/hicolor");
            if hicolor.is_dir() {
                let _ = Command::new(cache_cmd).arg("-f").arg("-t").arg(hicolor).output();
            }
        }
    }
}

pub fn clear_assets_at(assets_dir: &Path, remove_launcher_icon: bool) -> Result<(), String> {
    if assets_dir.exists() {
        fs::remove_dir_all(assets_dir)
            .map_err(|e| format!("Failed removing imported assets dir: {e}"))?;
    }
    if remove_launcher_icon {
        remove_hicolor_icons();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_test_tiff_two_pages() -> Vec<u8> {
        let mut buf = Cursor::new(Vec::new());
        let mut encoder = tiff::encoder::TiffEncoder::new(&mut buf).unwrap();
        // Page 1: 2x2 red (@1x)
        let p1: Vec<u8> = [255, 0, 0, 255].repeat(4);
        encoder
            .write_image::<tiff::encoder::colortype::RGBA8>(2, 2, &p1)
            .unwrap();
        // Page 2: 4x4 blue (@2x)
        let p2: Vec<u8> = [0, 0, 255, 255].repeat(16);
        encoder
            .write_image::<tiff::encoder::colortype::RGBA8>(4, 4, &p2)
            .unwrap();
        buf.into_inner()
    }

    #[test]
    fn multipage_tiff_selects_highest_resolution_page_and_outputs_png() {
        let tiff_bytes = encode_test_tiff_two_pages();
        let png_bytes = convert_tiff_highest_res_to_png(&tiff_bytes).unwrap();
        assert_eq!(&png_bytes[..8], b"\x89PNG\r\n\x1a\n");

        let decoder = png::Decoder::new(Cursor::new(&png_bytes));
        let mut reader = decoder.read_info().unwrap();
        let mut out = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut out).unwrap();
        assert_eq!((info.width, info.height), (4, 4));
        // Should be blue pixel from page 2 (@2x), not red from page 1.
        assert_eq!(&out[..4], &[0, 0, 255, 255]);
    }

    fn build_minimal_gray_alpha_tiff() -> Vec<u8> {
        // Minimal little-endian TIFF matching macOS HandShaker LA icons:
        // Photometric=BlackIsZero (1), SamplesPerPixel=2, BitsPerSample=[8,8], ExtraSamples=[2].
        let pixels: [u8; 8] = [
            10, 255, 80, 128,
            200, 64, 255, 0,
        ];
        let mut buf = Vec::new();
        buf.extend_from_slice(b"II"); // little-endian
        buf.extend_from_slice(&42u16.to_le_bytes());
        buf.extend_from_slice(&8u32.to_le_bytes()); // IFD offset

        let push_entry = |b: &mut Vec<u8>, tag: u16, typ: u16, count: u32, val: u32| {
            b.extend_from_slice(&tag.to_le_bytes());
            b.extend_from_slice(&typ.to_le_bytes());
            b.extend_from_slice(&count.to_le_bytes());
            b.extend_from_slice(&val.to_le_bytes());
        };

        let num_entries: u16 = 9;
        let ifd_end = 8 + 2 + (num_entries as u32) * 12 + 4;
        let strip_offset = ifd_end;

        buf.extend_from_slice(&num_entries.to_le_bytes());
        push_entry(&mut buf, 256, 4, 1, 2); // ImageWidth = 2
        push_entry(&mut buf, 257, 4, 1, 2); // ImageLength = 2
        // Two SHORT values (4 bytes total) fit inline in the TIFF value field.
        push_entry(&mut buf, 258, 3, 2, u32::from_le_bytes([8, 0, 8, 0])); // BitsPerSample = [8, 8]
        push_entry(&mut buf, 259, 3, 1, 1); // Compression = None
        push_entry(&mut buf, 262, 3, 1, 1); // PhotometricInterpretation = BlackIsZero
        push_entry(&mut buf, 273, 4, 1, strip_offset); // StripOffsets
        push_entry(&mut buf, 277, 3, 1, 2); // SamplesPerPixel = 2
        push_entry(&mut buf, 279, 4, 1, pixels.len() as u32); // StripByteCounts
        push_entry(&mut buf, 338, 3, 1, 2); // ExtraSamples = UnassociatedAlpha (2)
        buf.extend_from_slice(&0u32.to_le_bytes()); // next IFD = 0

        buf.extend_from_slice(&pixels);
        buf
    }

    #[test]
    fn gray_alpha_multiband_tiff_decodes_to_grayscale_alpha_png() {
        let tiff_bytes = build_minimal_gray_alpha_tiff();
        let mut decoder = Decoder::new(Cursor::new(&tiff_bytes)).unwrap();
        assert!(matches!(
            decoder.colortype().unwrap(),
            ColorType::Multiband { num_samples: 2, .. } | ColorType::GrayA(_)
        ));

        let png_bytes = convert_tiff_highest_res_to_png(&tiff_bytes).unwrap();
        let png_decoder = png::Decoder::new(Cursor::new(&png_bytes));
        let mut reader = png_decoder.read_info().unwrap();
        let mut out = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut out).unwrap();
        assert_eq!((info.width, info.height), (2, 2));
        assert_eq!(info.color_type, png::ColorType::GrayscaleAlpha);
        assert_eq!(&out[..8], &[10, 255, 80, 128, 200, 64, 255, 0]);
    }

    #[test]
    fn icns_parser_extracts_highest_priority_embedded_png() {
        let small_png = b"\x89PNG\r\n\x1a\nsmall".to_vec();
        let large_png = b"\x89PNG\r\n\x1a\nlarge_icon_payload".to_vec();

        let mut body = Vec::new();
        body.extend_from_slice(b"ic07");
        body.extend_from_slice(&((8 + small_png.len()) as u32).to_be_bytes());
        body.extend_from_slice(&small_png);

        body.extend_from_slice(b"ic10");
        body.extend_from_slice(&((8 + large_png.len()) as u32).to_be_bytes());
        body.extend_from_slice(&large_png);

        // Invalid non-PNG chunk should be ignored.
        body.extend_from_slice(b"ic09");
        body.extend_from_slice(&12u32.to_be_bytes());
        body.extend_from_slice(b"JUNK");

        let mut icns = Vec::new();
        icns.extend_from_slice(b"icns");
        icns.extend_from_slice(&((8 + body.len()) as u32).to_be_bytes());
        icns.extend_from_slice(&body);

        assert_eq!(extract_png_from_icns(&icns), Some(large_png));
        assert_eq!(extract_png_from_icns(b"not-icns"), None);
    }

    #[test]
    fn aiff_pcm_converts_to_valid_wav() {
        // Build minimal 1-channel, 16-bit, 44100 Hz AIFF with 2 samples.
        let mut comm = Vec::new();
        comm.extend_from_slice(&1u16.to_be_bytes()); // channels
        comm.extend_from_slice(&2u32.to_be_bytes()); // frames
        comm.extend_from_slice(&16u16.to_be_bytes()); // sample size
        // 44100 Hz in 80-bit IEEE 754 extended: 0x400E 0xAC44000000000000
        comm.extend_from_slice(&[0x40, 0x0E, 0xAC, 0x44, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]);

        let mut ssnd = Vec::new();
        ssnd.extend_from_slice(&0u32.to_be_bytes()); // offset
        ssnd.extend_from_slice(&0u32.to_be_bytes()); // blockSize
        ssnd.extend_from_slice(&0x1234i16.to_be_bytes());
        ssnd.extend_from_slice(&(-0x2345i16).to_be_bytes());

        let mut form_body = Vec::new();
        form_body.extend_from_slice(b"AIFF");
        form_body.extend_from_slice(b"COMM");
        form_body.extend_from_slice(&(comm.len() as u32).to_be_bytes());
        form_body.extend_from_slice(&comm);
        form_body.extend_from_slice(b"SSND");
        form_body.extend_from_slice(&(ssnd.len() as u32).to_be_bytes());
        form_body.extend_from_slice(&ssnd);

        let mut aiff = Vec::new();
        aiff.extend_from_slice(b"FORM");
        aiff.extend_from_slice(&(form_body.len() as u32).to_be_bytes());
        aiff.extend_from_slice(&form_body);

        let wav = convert_aiff_pcm_to_wav(&aiff).unwrap();
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(&wav[44..46], &0x1234i16.to_le_bytes());
        assert_eq!(&wav[46..48], &(-0x2345i16).to_le_bytes());
    }

    #[test]
    fn slot_mapper_resolves_verified_macos_filenames_including_chinese_stems() {
        let entries = vec![
            AssetManifestEntry {
                category: "images".to_owned(),
                filename: "AppIcon.png".to_owned(),
                relative_source: "AppIcon.icns".to_owned(),
                size_bytes: 100,
                sha256: "a".repeat(64),
            },
            AssetManifestEntry {
                category: "images".to_owned(),
                filename: "icon_folder.png".to_owned(),
                relative_source: "icon_folder.tiff".to_owned(),
                size_bytes: 100,
                sha256: "b".repeat(64),
            },
            AssetManifestEntry {
                category: "images".to_owned(),
                filename: "folder_camer.png".to_owned(),
                relative_source: "folder_camer.tiff".to_owned(),
                size_bytes: 100,
                sha256: "c".repeat(64),
            },
            AssetManifestEntry {
                category: "images".to_owned(),
                filename: "empty_photo.png".to_owned(),
                relative_source: "empty_photo.tiff".to_owned(),
                size_bytes: 100,
                sha256: "d".repeat(64),
            },
            AssetManifestEntry {
                category: "images".to_owned(),
                filename: "folder_music.png".to_owned(),
                relative_source: "folder_music.tiff".to_owned(),
                size_bytes: 100,
                sha256: "e".repeat(64),
            },
            AssetManifestEntry {
                category: "images".to_owned(),
                filename: "HandShaker_icon_12345678.png".to_owned(),
                relative_source: "HandShaker_连接手机信息_电量icon_.tiff".to_owned(),
                size_bytes: 100,
                sha256: "1".repeat(64),
            },
            AssetManifestEntry {
                category: "sounds".to_owned(),
                filename: "empty_trash.wav".to_owned(),
                relative_source: "empty_trash.aif".to_owned(),
                size_bytes: 100,
                sha256: "2".repeat(64),
            },
        ];

        let slots = build_slot_map(&entries);
        assert_eq!(slots.get("appIcon").map(String::as_str), Some("images/AppIcon.png"));
        assert_eq!(slots.get("fileFolder").map(String::as_str), Some("images/icon_folder.png"));
        assert_eq!(slots.get("folderCamera").map(String::as_str), Some("images/folder_camer.png"));
        assert_eq!(slots.get("emptyPhotos").map(String::as_str), Some("images/empty_photo.png"));
        assert_eq!(slots.get("navMusic").map(String::as_str), Some("images/folder_music.png"));
        assert_eq!(slots.get("folderMusic").map(String::as_str), Some("images/folder_music.png"));
        assert_eq!(
            slots.get("storageBattery").map(String::as_str),
            Some("images/HandShaker_icon_12345678.png")
        );
        assert_eq!(
            slots.get("soundEmptyTrash").map(String::as_str),
            Some("sounds/empty_trash.wav")
        );
    }

    #[test]
    fn sanitize_output_stem_avoids_chinese_collisions() {
        let s1 = sanitize_output_stem("HandShaker_连接手机信息_电量icon_", &"aaaa1111".repeat(8));
        let s2 = sanitize_output_stem("HandShaker_连接手机信息_应用icon_", &"bbbb2222".repeat(8));
        assert_ne!(s1, s2);
        assert!(s1.is_ascii());
        assert!(s2.is_ascii());
    }

    #[test]
    fn lzvn_decoder_handles_literals_and_matches() {
        // sml_l (5 bytes: "Hello"), sml_d (l=0, m=5, d=5 => "Hello"), EOS (0x06)
        // sml_d encoding: op = (l << 6) | ((m - 3) << 3) | (d >> 8); b1 = d & 0xff
        let encoded = [
            0xE5, b'H', b'e', b'l', b'l', b'o',
            0x10, 0x05, // l=0, m=5, d=5
            0x0E,       // NOP
            0x06,       // EOS
        ];
        assert_eq!(lzvn_decode(&encoded).unwrap(), b"HelloHello");
    }

    #[test]
    fn slot_mapper_maps_assets_car_sidebar_icons_and_keeps_folder_icons() {
        let make = |filename: &str, rel: &str| AssetManifestEntry {
            category: "images".to_owned(),
            filename: filename.to_owned(),
            relative_source: rel.to_owned(),
            size_bytes: 100,
            sha256: "a".repeat(64),
        };
        let entries = vec![
            make("car_connect.png", "Assets.car/HandShaker_边栏导航_连接手机HandShaker_icon.png"),
            make("car_files.png", "Assets.car/HandShaker_边栏导航_全部文件.png"),
            make("car_photos.png", "Assets.car/HandShaker_边栏导航_图片icon.png"),
            make("car_videos.png", "Assets.car/HandShaker_边栏导航_视频icon.png"),
            make("car_music.png", "Assets.car/HandShaker_边栏导航_音乐icon.png"),
            make("car_clip.png", "Assets.car/HandShaker_边栏导航_剪贴板icon.png"),
            make("car_dl.png", "Assets.car/HandShaker_边栏导航_下载icon.png"),
            make("car_settings.png", "Assets.car/HandShaker_同步设置icon_norml_.png"),
            make("folder_photo.png", "folder_photo.tiff"),
            make("folder_music.png", "folder_music.tiff"),
            make("icon_folder.png", "icon_folder.tiff"),
            make("videoIcon.png", "videoIcon.tiff"),
        ];

        let slots = build_slot_map(&entries);
        assert_eq!(slots.get("navConnect").map(String::as_str), Some("images/car_connect.png"));
        assert_eq!(slots.get("navFiles").map(String::as_str), Some("images/car_files.png"));
        assert_eq!(slots.get("navPhotos").map(String::as_str), Some("images/car_photos.png"));
        assert_eq!(slots.get("navVideos").map(String::as_str), Some("images/car_videos.png"));
        assert_eq!(slots.get("navMusic").map(String::as_str), Some("images/car_music.png"));
        assert_eq!(slots.get("navClipboard").map(String::as_str), Some("images/car_clip.png"));
        assert_eq!(slots.get("navTransfers").map(String::as_str), Some("images/car_dl.png"));
        assert_eq!(slots.get("navSettings").map(String::as_str), Some("images/car_settings.png"));
        assert_eq!(slots.get("folderPhoto").map(String::as_str), Some("images/folder_photo.png"));
        assert_eq!(slots.get("folderMusic").map(String::as_str), Some("images/folder_music.png"));
        assert_eq!(slots.get("fileFolder").map(String::as_str), Some("images/icon_folder.png"));
    }

    #[test]
    fn total_known_slots_deduplicates_alias_targets() {
        let mut expected: HashSet<&str> = HashSet::new();
        for &(_, slot) in EXACT_STEM_SLOTS {
            expected.insert(slot);
        }
        for &(_, dst) in ALIAS_SLOTS {
            expected.insert(dst);
        }
        assert_eq!(total_known_slots(), expected.len());
        assert_eq!(total_known_slots(), 70);
    }

    #[test]
    fn crop_bgra_rect_extracts_centered_region() {
        // 4x4 BGRA with extra 4-byte row padding (stride = 20 bytes/row).
        let mut raw = Vec::new();
        for y in 0u8..4 {
            for x in 0u8..4 {
                raw.extend_from_slice(&[x, y, x + y, 255]);
            }
            raw.extend_from_slice(&[0xaa, 0xbb, 0xcc, 0xdd]);
        }
        let cropped = crop_bgra_rect(&raw, 4, 4, 1, 1, 2, 2).unwrap();
        assert_eq!(cropped.len(), 2 * 2 * 4);
        assert_eq!(&cropped[0..4], &[1, 1, 2, 255]);
        assert_eq!(&cropped[4..8], &[2, 1, 3, 255]);
        assert_eq!(&cropped[8..12], &[1, 2, 3, 255]);
        assert_eq!(&cropped[12..16], &[2, 2, 4, 255]);
        assert!(crop_bgra_rect(&raw, 4, 4, 3, 3, 2, 2).is_none());
    }
}
