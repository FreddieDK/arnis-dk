//! Arnis-DK: picture signs on the landmark folder's models. A shop's name in blocks cannot be
//! read on a wall that runs askew, so a model may carry its signs as pictures: locked maps in
//! item frames, as the road signs are. They stand in `signs.json` beside `landmarks.json`, a
//! file of its own so that a version without them still reads the folder. A player can knock
//! them down like any other sign.

use crate::decals::DecalKey;
use crate::world_editor::WorldEditor;
use std::collections::{BTreeMap, HashMap};
use std::path::Path;

/// A folder's `signs.json`: the signs of each landmark, by its name.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SignFile {
    version: u32,
    signs: BTreeMap<String, Vec<SignEntry>>,
}

/// One sign: `image` names a PNG relative to `signs.json`, 128 pixels to a block. `x`, `y`, `z`
/// is the model's block behind the sign's top left tile, as one sees it from the front.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SignEntry {
    image: String,
    x: i32,
    y: i32,
    z: i32,
    facing: Facing,
    cols: u8,
    rows: u8,
}

/// The side of the world a sign looks towards.
#[derive(serde::Deserialize, Clone, Copy)]
#[serde(rename_all = "snake_case")]
enum Facing {
    North = 2,
    South = 3,
    West = 4,
    East = 5,
}

/// One sign on a model, in the model's own cells.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Sign {
    pub image: &'static str,
    pub at: (i32, i32, i32),
    /// As an item frame has it: 2 north, 3 south, 4 west, 5 east.
    pub facing: i8,
    pub cols: u8,
    pub rows: u8,
}

impl Sign {
    pub fn key(&self) -> DecalKey {
        DecalKey::Art {
            name: self.image,
            cols: self.cols,
            rows: self.rows,
        }
    }

    /// The model's block behind a tile, counted from the top left one.
    pub fn block(&self, col: i32, row: i32) -> (i32, i32, i32) {
        let (rx, rz) = match self.facing {
            2 => (-1, 0),
            4 => (0, 1),
            5 => (0, -1),
            _ => (1, 0),
        };
        let (x, y, z) = self.at;
        (x + rx * col, y - row, z + rz * col)
    }
}

/// What a folder's `signs.json` holds.
#[derive(Default)]
pub(crate) struct Signs {
    by_landmark: HashMap<String, Vec<Sign>>,
    art: HashMap<&'static str, &'static [u8]>,
}

static SIGNS: std::sync::OnceLock<Signs> = std::sync::OnceLock::new();

/// Reads `dir`'s signs once, for every later world. A folder without any is fine.
pub(crate) fn load(dir: &Path) -> Result<(), String> {
    let signs = read(dir)?;
    SIGNS
        .set(signs)
        .map_err(|_| "the landmark folder's signs were already read".to_string())
}

fn read(dir: &Path) -> Result<Signs, String> {
    let path = dir.join("signs.json");
    if !path.exists() {
        return Ok(Signs::default());
    }
    let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let file: SignFile =
        serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    if file.version != 1 {
        return Err(format!(
            "{}: version {} is not 1",
            path.display(),
            file.version
        ));
    }
    let mut read = Signs::default();
    for (landmark, entries) in file.signs {
        let mut signs = Vec::with_capacity(entries.len());
        for e in entries {
            if e.cols == 0 || e.rows == 0 {
                return Err(format!("{landmark}: a sign without a size"));
            }
            let image = match read.art.get_key_value(e.image.as_str()) {
                Some((&name, _)) => name,
                None => {
                    let file = dir.join(&e.image);
                    let bytes =
                        std::fs::read(&file).map_err(|err| format!("{}: {err}", file.display()))?;
                    let name: &'static str = Box::leak(e.image.into_boxed_str());
                    read.art.insert(name, Box::leak(bytes.into_boxed_slice()));
                    name
                }
            };
            signs.push(Sign {
                image,
                at: (e.x, e.y, e.z),
                facing: e.facing as i8,
                cols: e.cols,
                rows: e.rows,
            });
        }
        read.by_landmark.insert(landmark, signs);
    }
    Ok(read)
}

/// The signs a landmark carries.
pub(crate) fn of(landmark: &str) -> &'static [Sign] {
    SIGNS
        .get()
        .and_then(|s| s.by_landmark.get(landmark))
        .map_or(&[], Vec::as_slice)
}

/// Every landmark with signs, for the test that holds them to their models.
#[cfg(test)]
pub(crate) fn all() -> impl Iterator<Item = (&'static str, &'static [Sign])> {
    SIGNS
        .get()
        .into_iter()
        .flat_map(|s| s.by_landmark.iter())
        .map(|(name, signs)| (name.as_str(), signs.as_slice()))
}

/// The picture a sign's key names.
pub(crate) fn art(name: &str) -> Option<&'static [u8]> {
    SIGNS.get()?.art.get(name).copied()
}

/// Hangs `signs` on a model that is in the world; `world` gives a model block's own place. A
/// tile without a wall behind it or with something before it is left out. Returns the tiles hung.
pub(crate) fn hang(
    editor: &mut WorldEditor,
    signs: &[Sign],
    world: impl Fn((i32, i32, i32)) -> (i32, i32, i32),
) -> usize {
    let Some(ctx) = editor.signage() else {
        return 0;
    };
    let mut hung = 0;
    for sign in signs {
        let Some(entry) = ctx.registry.get(&sign.key()) else {
            continue;
        };
        for row in 0..i32::from(sign.rows) {
            for col in 0..i32::from(sign.cols) {
                let (x, y, z) = world(sign.block(col, row));
                if editor.get_block_absolute(x, y, z).is_none() {
                    continue;
                }
                let id = entry.tile_id(col as u32, row as u32);
                if editor.place_map_decal_ex(x, y, z, sign.facing, id, 0, false, true) {
                    hung += 1;
                }
            }
        }
    }
    hung
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block_definitions::WHITE_CONCRETE;
    use crate::coordinate_system::cartesian::XZBBox;
    use crate::coordinate_system::geographic::LLBBox;
    use crate::element_processing::signage::SignageContext;
    use std::sync::Arc;

    /// A folder of its own holding `signs` as `signs.json` and a picture.
    fn a_folder(signs: Option<&str>) -> std::path::PathBuf {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "arnis-landmark-signs-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("name.png"), b"a picture").unwrap();
        if let Some(signs) = signs {
            std::fs::write(dir.join("signs.json"), signs).unwrap();
        }
        dir
    }

    const TWO: &str = r#"{"version": 1, "signs": {"Shop": [
        {"image": "name.png", "x": 4, "y": 6, "z": 2, "facing": "north", "cols": 3, "rows": 2},
        {"image": "name.png", "x": 4, "y": 6, "z": 2, "facing": "east", "cols": 3, "rows": 2}]}}"#;

    #[test]
    fn a_folder_without_signs_reads() {
        let read = read(&a_folder(None)).expect("reads");
        assert!(read.by_landmark.is_empty() && read.art.is_empty());
    }

    #[test]
    fn signs_read_and_share_their_picture() {
        let read = read(&a_folder(Some(TWO))).expect("reads");
        let signs = &read.by_landmark["Shop"];
        assert_eq!(signs.len(), 2);
        assert_eq!((signs[0].facing, signs[1].facing), (2, 5));
        assert_eq!(signs[0].key(), signs[1].key());
        assert_eq!(read.art.len(), 1);
        assert_eq!(read.art["name.png"], b"a picture");
        // Seen from the north, right is west; from the east, right is north.
        assert_eq!(signs[0].block(2, 1), (2, 5, 2));
        assert_eq!(signs[1].block(2, 1), (4, 5, 0));
    }

    #[test]
    fn a_sign_without_its_picture_is_refused() {
        let error = read(&a_folder(Some(&TWO.replace("name.png", "gone.png"))))
            .err()
            .expect("refused");
        assert!(error.contains("gone.png"), "{error}");
    }

    #[test]
    fn a_sign_hangs_where_there_is_wall_behind_it() {
        let bbox = XZBBox::rect_from_xz_lengths(40.0, 40.0).unwrap();
        let ll = LLBBox::new(55.0, 12.0, 55.001, 12.001).unwrap();
        let mut editor =
            WorldEditor::new(std::path::PathBuf::from("/dev/null/unused"), &bbox, ll);
        let sign = Sign {
            image: "name.png",
            at: (4, 6, 2),
            facing: 2,
            cols: 3,
            rows: 2,
        };
        // The wall lacks the block behind the last tile of the lower row.
        for col in 0..3 {
            for row in 0..2 {
                if (col, row) != (2, 1) {
                    let (x, y, z) = sign.block(col, row);
                    editor.set_block_absolute(WHITE_CONCRETE, x + 10, y, z + 10, None, None);
                }
            }
        }
        editor.set_map_decals(true);
        let ctx = Arc::new(SignageContext::with_keys(vec![sign.key()]));
        editor.set_signage(Arc::clone(&ctx));
        let hung = hang(&mut editor, &[sign], |(x, y, z)| (x + 10, y, z + 10));
        assert_eq!(hung, 5);
        let entry = ctx.registry.get(&sign.key()).unwrap();
        let frames = editor.item_frames();
        assert_eq!(frames.len(), 5);
        let first = frames.iter().find(|f| f.map_id == entry.base_id).unwrap();
        assert_eq!((first.x, first.y, first.z), (14, 6, 11));
        let right = frames.iter().find(|f| f.map_id == entry.tile_id(1, 0));
        assert_eq!(right.map(|f| f.x), Some(13));
    }
}
