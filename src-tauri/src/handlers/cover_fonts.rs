use std::{
    collections::{btree_map::Entry, BTreeMap},
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
    sync::OnceLock,
};

use fontdb::{Database, Language, Source};
use serde::Serialize;

use crate::{state::State, state_type};

#[cfg(not(test))]
use tauri::State as TauriState;

static SYSTEM_FONTS: OnceLock<Database> = OnceLock::new();
static FONT_FAMILIES: OnceLock<Vec<CoverFontFamily>> = OnceLock::new();

const FONT_EXTENSIONS: &[&str] = &["ttf", "otf", "ttc", "otc"];

#[derive(Debug, Clone, Serialize)]
pub struct CoverFontFamily {
    /// Font family selected in the cover editor.
    family: String,
    /// Chinese family name shown beside `family`, when the font provides one.
    localized: Option<String>,
    /// Whether the font maps common Chinese characters itself.
    chinese: bool,
}

fn system_fonts() -> &'static Database {
    SYSTEM_FONTS.get_or_init(|| {
        let mut database = Database::new();
        database.load_system_fonts();
        database
    })
}

fn is_supported_font(path: &Path) -> bool {
    path.extension()
        .and_then(|value| value.to_str())
        .is_some_and(|extension| {
            FONT_EXTENSIONS
                .iter()
                .any(|supported| extension.eq_ignore_ascii_case(supported))
        })
}

/// Skip hidden system faces and names the cover style picker cannot represent.
fn is_selectable_family_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 200
        && !name.starts_with(['.', '*'])
        && !name
            .chars()
            .any(|c| c.is_control() || matches!(c, ',' | '\\' | '{' | '}' | '[' | ']'))
}

fn chinese_name_rank(language: Language) -> Option<u8> {
    match language {
        Language::Chinese_PeoplesRepublicOfChina => Some(0),
        Language::Chinese_Singapore => Some(1),
        Language::Chinese_Taiwan => Some(2),
        Language::Chinese_HongKongSAR => Some(3),
        Language::Chinese_MacaoSAR => Some(4),
        _ => None,
    }
}

/// Whether a face maps common Chinese characters. Only the table directory and
/// `cmap` are read, since CJK font files are often tens of megabytes.
fn covers_chinese(path: &Path, index: u32) -> bool {
    let read = || -> Option<bool> {
        let mut file = File::open(path).ok()?;
        let mut head = Vec::new();
        (&mut file).take(64 * 1024).read_to_end(&mut head).ok()?;
        let face = ttf_parser::RawFace::parse(&head, index).ok()?;
        let record = face
            .table_records
            .into_iter()
            .find(|record| record.tag == ttf_parser::Tag::from_bytes(b"cmap"))?;
        if record.length > 16 * 1024 * 1024 {
            return None;
        }
        file.seek(SeekFrom::Start(record.offset.into())).ok()?;
        let mut data = vec![0; record.length as usize];
        file.read_exact(&mut data).ok()?;
        let cmap = ttf_parser::cmap::Table::parse(&data)?;
        Some("中文封面".chars().all(|character| {
            cmap.subtables.into_iter().any(|subtable| {
                subtable.is_unicode() && subtable.glyph_index(character.into()).is_some()
            })
        }))
    };
    read().unwrap_or(false)
}

fn font_families(database: &Database) -> Vec<CoverFontFamily> {
    let mut families = BTreeMap::new();
    for face in database.faces() {
        let Source::File(path) = &face.source else {
            continue;
        };
        let Some((family, _)) = face.families.first() else {
            continue;
        };
        if !is_supported_font(path) || !is_selectable_family_name(family) {
            continue;
        }
        let localized = face
            .families
            .iter()
            .filter(|(name, _)| !name.eq_ignore_ascii_case(family))
            .filter_map(|(name, language)| Some((chinese_name_rank(*language)?, name)))
            .min_by_key(|(rank, _)| *rank)
            .map(|(_, name)| name.clone());
        match families.entry(family.to_lowercase()) {
            Entry::Occupied(mut entry) => {
                let existing: &mut CoverFontFamily = entry.get_mut();
                if existing.localized.is_none() {
                    existing.localized = localized;
                }
            }
            // Faces of one family share coverage; check only the first file.
            Entry::Vacant(entry) => {
                entry.insert(CoverFontFamily {
                    family: family.clone(),
                    localized,
                    chinese: covers_chinese(path, face.index),
                });
            }
        }
    }
    families.into_values().collect()
}

/// Cover previews and exports use the same installed fonts.
#[cfg_attr(not(test), tauri::command)]
pub async fn get_cover_font_families(
    _state: state_type!(),
) -> Result<Vec<CoverFontFamily>, String> {
    tokio::task::spawn_blocking(|| {
        FONT_FAMILIES
            .get_or_init(|| font_families(system_fonts()))
            .clone()
    })
    .await
    .map_err(|error| format!("读取系统字体列表失败：{error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sfnt_with_cmap(first: u32, last: u32) -> Vec<u8> {
        let mut cmap = Vec::new();
        for value in [0u16, 1, 3, 10] {
            cmap.extend(value.to_be_bytes()); // version, tables, Windows, UCS-4
        }
        cmap.extend(12u32.to_be_bytes()); // subtable offset
        cmap.extend(12u16.to_be_bytes()); // format
        cmap.extend(0u16.to_be_bytes());
        for value in [28u32, 0, 1, first, last, 1] {
            cmap.extend(value.to_be_bytes()); // length, language, groups, group
        }
        let mut font = Vec::new();
        font.extend(0x0001_0000u32.to_be_bytes());
        font.extend(1u16.to_be_bytes());
        font.extend([0; 6]);
        font.extend(*b"cmap");
        for value in [0u32, 28, cmap.len() as u32] {
            font.extend(value.to_be_bytes()); // checksum, offset, length
        }
        font.extend(cmap);
        font
    }

    fn add_named_face(database: &mut Database, path: &Path, families: &[(&str, Language)]) {
        database.push_face_info(fontdb::FaceInfo {
            id: fontdb::ID::dummy(),
            source: Source::File(path.to_path_buf()),
            index: 0,
            families: families
                .iter()
                .map(|(name, language)| (name.to_string(), *language))
                .collect(),
            post_script_name: families[0].0.to_string(),
            style: fontdb::Style::Normal,
            weight: fontdb::Weight::NORMAL,
            stretch: fontdb::Stretch::Normal,
            monospaced: false,
        });
    }

    #[test]
    fn chinese_coverage_is_read_from_the_font_cmap() {
        let directory = tempfile::tempdir().unwrap();
        let cjk = directory.path().join("cjk.ttf");
        let latin = directory.path().join("latin.ttf");
        let broken = directory.path().join("broken.ttf");
        std::fs::write(&cjk, sfnt_with_cmap(0x4E00, 0x9FFF)).unwrap();
        std::fs::write(&latin, sfnt_with_cmap(0x20, 0x7E)).unwrap();
        std::fs::write(&broken, b"not a font").unwrap();
        assert!(covers_chinese(&cjk, 0));
        assert!(!covers_chinese(&cjk, 1));
        assert!(!covers_chinese(&latin, 0));
        assert!(!covers_chinese(&broken, 0));
        assert!(!covers_chinese(&directory.path().join("missing.ttf"), 0));
    }

    #[test]
    fn font_families_merge_faces_and_skip_unsupported_names() {
        let directory = tempfile::tempdir().unwrap();
        let cjk = directory.path().join("hei.ttc");
        let latin = directory.path().join("latin.ttf");
        std::fs::write(&cjk, sfnt_with_cmap(0x4E00, 0x9FFF)).unwrap();
        std::fs::write(&latin, sfnt_with_cmap(0x20, 0x7E)).unwrap();
        let english = Language::English_UnitedStates;
        let mut database = Database::new();
        add_named_face(
            &mut database,
            &cjk,
            &[
                ("Test Hei", english),
                ("測試黑體", Language::Chinese_Taiwan),
                ("测试黑体", Language::Chinese_PeoplesRepublicOfChina),
            ],
        );
        add_named_face(&mut database, &latin, &[("test hei", english)]);
        add_named_face(&mut database, &latin, &[("Arial", english)]);
        add_named_face(&mut database, &latin, &[(".SF NS", english)]);
        add_named_face(&mut database, &latin, &[("Bad, Name", english)]);
        add_named_face(
            &mut database,
            Path::new("/fonts/a.pfb"),
            &[("Type1", english)],
        );

        let families = font_families(&database);
        let names: Vec<_> = families.iter().map(|font| font.family.as_str()).collect();
        assert_eq!(names, ["Arial", "Test Hei"]);
        assert!(!families[0].chinese && families[0].localized.is_none());
        assert!(families[1].chinese);
        assert_eq!(families[1].localized.as_deref(), Some("测试黑体"));
    }
}
