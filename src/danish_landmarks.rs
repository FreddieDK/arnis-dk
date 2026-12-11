//! Arnis-DK: corrections for buildings that neither OpenStreetMap nor the register describe
//! well enough to be known again. A landmark folder's `corrections.json` (`--landmarks-dir`;
//! the Danish one is a private repository of its own, see README) names them: by Wikidata QID,
//! which gets the tags a mapper could have given it (tags mapped in OpenStreetMap win), or by
//! way id, whose tags may replace wrong mapped ones; plus bridge pylons OpenStreetMap lacks and
//! ground the land cover gets wrong. They go on before the register's are lent, so a colour
//! given here keeps the register's brick off the walls (`danish_buildings::takes_from_register`).
use crate::args::Args;
use crate::coordinate_system::geographic::LLBBox;
use crate::osm_parser::{self, ProcessedElement};
use std::collections::HashMap;
use std::sync::OnceLock;

/// The top metres of a wall stand as glass of the wall's colour: a screen with the light
/// coming through it (`buildings::screen_top_band`).
pub const SCREEN_TOP_TAG: &str = "arnis:screen_top";
/// The ground floor is a glazed foyer, as a tower's lobby is: `yes`, or how many metres tall.
pub const GLAZED_BASE_TAG: &str = "arnis:glazed_base";
/// Set on every element this table has given tags, with the landmark's name: its walls and
/// roofs then win over the register's where its outline gives way to register houses
/// (`danish_buildings::inherit`).
pub const LANDMARK_TAG: &str = "arnis:landmark";
/// A bridge pylon's shape: `diamond`, its legs meeting at the top
/// (`buildings::generate_diamond_pylon`), or `single`, one column. The stays of either hang in
/// one plane down the middle of the deck.
pub const PYLON_SHAPE_TAG: &str = "arnis:pylon_shape";

/// Whether a pylon is a diamond (`PYLON_SHAPE_TAG`).
pub fn diamond_pylon(tags: &HashMap<String, String>) -> bool {
    tags.get(PYLON_SHAPE_TAG).map(String::as_str) == Some("diamond")
}

/// Whether a pylon's stays hang in one plane down the middle of the deck (`PYLON_SHAPE_TAG`).
pub fn central_stays(tags: &HashMap<String, String>) -> bool {
    matches!(
        tags.get(PYLON_SHAPE_TAG).map(String::as_str),
        Some("diamond" | "single")
    )
}

/// A folder's `corrections.json`.
#[derive(serde::Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Corrections {
    version: u32,
    /// Found by their Wikidata QID.
    #[serde(default)]
    landmarks: Vec<Landmark>,
    /// Found by their way id.
    #[serde(default)]
    parts: Vec<MappedPart>,
    #[serde(default)]
    pylons: Vec<AddedPylon>,
    #[serde(default)]
    grounds: Vec<AddedGround>,
}

/// One landmark: its Wikidata QID, its name for the log, and its tags.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Landmark {
    qid: String,
    name: String,
    tags: Vec<(String, String)>,
    #[serde(default)]
    #[allow(dead_code)]
    notes: Vec<String>,
}

/// Parts of a landmark with no Wikidata QID of their own, found by their OSM way id.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct MappedPart {
    ways: Vec<u64>,
    name: String,
    tags: Vec<(String, String)>,
    /// The tags here replace the mapped ones, where those are wrong.
    #[serde(default)]
    replace: bool,
    #[serde(default)]
    #[allow(dead_code)]
    notes: Vec<String>,
}

/// A bridge pylon OpenStreetMap does not map yet, added as a building.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct AddedPylon {
    /// Ids for its way and its four nodes, far above OpenStreetMap's own.
    id: u64,
    name: String,
    /// Its middle.
    lat: f64,
    lon: f64,
    /// The deck's direction there, east and north.
    along: (f64, f64),
    /// Its outline along and across the deck, in metres.
    size_m: (f64, f64),
    height_m: f64,
    shape: String,
    #[serde(default)]
    #[allow(dead_code)]
    notes: Vec<String>,
}

/// Ground the satellite land cover gets wrong round a landmark. The mapped outline is copied as
/// an area of its own, under an id of its own, so the landmark that replaces the outline still
/// takes the original and the copy is drawn as ground.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct AddedGround {
    /// The mapped way whose outline the ground follows.
    way: u64,
    /// The copy's id, far above OpenStreetMap's own.
    id: u64,
    tags: Vec<(String, String)>,
    #[serde(default)]
    #[allow(dead_code)]
    notes: Vec<String>,
}

/// The corrections read at start, or none.
static LOADED: OnceLock<Corrections> = OnceLock::new();

fn corrections() -> &'static Corrections {
    LOADED.get_or_init(Corrections::default)
}

/// Reads `dir`'s `corrections.json`, if it has one, for every later world; returns how many
/// buildings, pylons and grounds it names.
pub fn load_folder(dir: &std::path::Path) -> Result<usize, String> {
    let path = dir.join("corrections.json");
    if !path.exists() {
        return Ok(0);
    }
    let read = Corrections::read(&path)?;
    let count = read.landmarks.len() + read.parts.len() + read.pylons.len() + read.grounds.len();
    LOADED
        .set(read)
        .map_err(|_| "the corrections were already read".to_string())?;
    Ok(count)
}

impl Corrections {
    fn read(path: &std::path::Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        Self::parse(&text).map_err(|e| format!("{}: {e}", path.display()))
    }

    fn parse(text: &str) -> Result<Self, String> {
        let read: Self = serde_json::from_str(text).map_err(|e| e.to_string())?;
        if read.version != 1 {
            return Err(format!("version {} is not 1", read.version));
        }
        Ok(read)
    }
}

/// The pylons of the corrections within `bbox`, as buildings.
pub fn added_pylons(args: &Args, bbox: LLBBox) -> Vec<ProcessedElement> {
    corrections().added_pylons(args, bbox)
}

/// The grounds of the corrections whose outline is among `elements`.
pub fn added_grounds(elements: &[ProcessedElement]) -> Vec<ProcessedElement> {
    corrections().added_grounds(elements)
}

/// Gives each building the corrections name among `elements` its tags; returns their names.
pub fn apply(elements: &mut [ProcessedElement]) -> Vec<String> {
    corrections().apply(elements)
}

impl Corrections {
    fn added_pylons(&self, args: &Args, bbox: LLBBox) -> Vec<ProcessedElement> {
        let mut elements = Vec::new();
        for pylon in &self.pylons {
            let (ax, az) = pylon.along;
            let (half_along, half_across) = (pylon.size_m.0 / 2.0, pylon.size_m.1 / 2.0);
            let metres_east = 111_320.0 * pylon.lat.to_radians().cos();
            let corners = [(1.0, 1.0), (1.0, -1.0), (-1.0, -1.0), (-1.0, 1.0)].map(|(s, t)| {
                // Along the deck, then across it to the left (east of a deck heading south).
                let east = s * half_along * ax - t * half_across * az;
                let north = s * half_along * az + t * half_across * ax;
                (
                    pylon.lat + north / 110_574.0,
                    pylon.lon + east / metres_east,
                )
            });
            // Keys from constants go in by hand: `json!` reads a bare name as the key itself.
            let tags: serde_json::Map<String, serde_json::Value> = [
                ("building", "service".to_string()),
                ("bridge:support", "pylon".to_string()),
                ("height", pylon.height_m.to_string()),
                ("name", pylon.name.clone()),
                (PYLON_SHAPE_TAG, pylon.shape.clone()),
            ]
            .into_iter()
            .map(|(k, v)| (k.to_string(), serde_json::Value::String(v)))
            .collect();
            let mut raw = vec![serde_json::json!({
                "type": "way",
                "id": pylon.id,
                "nodes": [pylon.id + 1, pylon.id + 2, pylon.id + 3, pylon.id + 4, pylon.id + 1],
                "tags": tags,
            })];
            for (i, (lat, lon)) in corners.iter().enumerate() {
                raw.push(serde_json::json!({
                    "type": "node", "id": pylon.id + 1 + i as u64, "lat": lat, "lon": lon,
                }));
            }
            let Ok(data) = serde_json::from_value::<osm_parser::OsmData>(
                serde_json::json!({ "elements": raw }),
            ) else {
                continue;
            };
            let (parsed, ..) = osm_parser::parse_osm_data(
                data,
                bbox,
                false,
                &crate::projection::ProjectionSpec::from_args(args),
            );
            elements.extend(
                parsed
                    .into_iter()
                    .filter(|e| matches!(e, ProcessedElement::Way(w) if w.nodes.len() >= 4)),
            );
        }
        elements
    }

    fn added_grounds(&self, elements: &[ProcessedElement]) -> Vec<ProcessedElement> {
        elements
            .iter()
            .filter_map(|element| {
                let ProcessedElement::Way(way) = element else {
                    return None;
                };
                let ground = self.grounds.iter().find(|g| g.way == way.id)?;
                let mut copy = way.clone();
                copy.id = ground.id;
                copy.tags = ground.tags.iter().cloned().collect();
                Some(ProcessedElement::Way(copy))
            })
            .collect()
    }

    fn apply(&self, elements: &mut [ProcessedElement]) -> Vec<String> {
        let mut found: Vec<String> = Vec::new();
        for element in elements.iter_mut() {
            let way_id = match element {
                ProcessedElement::Way(w) => Some(w.id),
                _ => None,
            };
            let tags = match element {
                ProcessedElement::Way(w) => &mut w.tags,
                ProcessedElement::Relation(r) => &mut r.tags,
                ProcessedElement::Node(_) => continue,
            };
            if !tags.contains_key("building") && !tags.contains_key("building:part") {
                continue;
            }
            if let Some(part) =
                way_id.and_then(|id| self.parts.iter().find(|p| p.ways.contains(&id)))
            {
                for (key, value) in &part.tags {
                    if part.replace {
                        tags.insert(key.clone(), value.clone());
                    } else {
                        tags.entry(key.clone()).or_insert_with(|| value.clone());
                    }
                }
                tags.insert(LANDMARK_TAG.to_string(), part.name.clone());
                if !found.contains(&part.name) {
                    found.push(part.name.clone());
                }
            }
            let Some(landmark) = tags
                .get("wikidata")
                .and_then(|q| self.landmarks.iter().find(|l| l.qid == q.trim()))
            else {
                continue;
            };
            for (key, value) in &landmark.tags {
                tags.entry(key.clone()).or_insert_with(|| value.clone());
            }
            tags.insert(LANDMARK_TAG.to_string(), landmark.name.clone());
            found.push(landmark.name.clone());
        }
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::osm_parser::ProcessedWay;
    use std::collections::HashMap;

    /// A made-up folder's corrections: a concert hall by QID, two pylons and a roof part by
    /// way id, a pylon OpenStreetMap lacks, and a castle ward's grass.
    const EXAMPLE: &str = r##"{
        "version": 1,
        "landmarks": [{"qid": "Q1", "name": "Koncertsal", "tags": [
            ["building:colour", "#2a4ba0"], ["window", "no"], ["roof:shape", "flat"],
            ["arnis:screen_top", "6"], ["arnis:glazed_base", "8"]]}],
        "parts": [
            {"ways": [11, 12], "name": "Broen, pyloner", "tags": [["arnis:pylon_shape", "diamond"]]},
            {"ways": [21], "name": "Slottet, tag", "tags": [["roof:colour", "#94969a"]], "replace": true}],
        "pylons": [{"id": 9100000000000, "name": "Ny bro, pylon", "lat": 54.9733, "lon": 11.8672,
            "along": [-0.2682, -0.9634], "size_m": [6.0, 2.0], "height_m": 102.0, "shape": "single"}],
        "grounds": [{"way": 31, "id": 9100000000100, "tags": [["landuse", "grass"]]}]
    }"##;

    fn example() -> Corrections {
        Corrections::parse(EXAMPLE).expect("example")
    }

    fn way(id: u64, pairs: &[(&str, &str)]) -> ProcessedElement {
        ProcessedElement::Way(ProcessedWay {
            id,
            nodes: Vec::new(),
            tags: pairs
                .iter()
                .map(|&(k, v)| (k.to_string(), v.to_string()))
                .collect::<HashMap<_, _>>(),
        })
    }

    #[test]
    fn a_landmark_found_by_its_qid_gets_its_tags() {
        let mut elements = vec![way(1, &[("building", "yes"), ("wikidata", "Q1")])];
        assert_eq!(example().apply(&mut elements), vec!["Koncertsal"]);
        let tags = elements[0].tags();
        assert_eq!(tags["building:colour"], "#2a4ba0");
        assert_eq!(tags["window"], "no");
        assert_eq!(tags[SCREEN_TOP_TAG], "6");
        assert_eq!(tags[GLAZED_BASE_TAG], "8");
        assert_eq!(tags[LANDMARK_TAG], "Koncertsal");
    }

    #[test]
    fn a_mapped_tag_wins() {
        let mut elements = vec![way(
            1,
            &[
                ("building", "yes"),
                ("wikidata", "Q1"),
                ("roof:shape", "skillion"),
            ],
        )];
        example().apply(&mut elements);
        assert_eq!(elements[0].tags()["roof:shape"], "skillion");
        assert_eq!(elements[0].tags()["building:colour"], "#2a4ba0");
    }

    #[test]
    fn parts_found_by_way_id_and_their_names_once() {
        let pylon = |id| way(id, &[("building", "service"), ("bridge:support", "pylon")]);
        let mut elements = vec![pylon(11), pylon(12)];
        assert_eq!(example().apply(&mut elements), vec!["Broen, pyloner"]);
        assert!(elements.iter().all(|e| diamond_pylon(e.tags())));
    }

    #[test]
    fn a_part_that_replaces_overrides_the_mapped_tag_and_keeps_the_rest() {
        let part = |id| {
            way(
                id,
                &[
                    ("building:part", "yes"),
                    ("roof:material", "copper"),
                    ("roof:colour", "#46323c"),
                ],
            )
        };
        let mut elements = vec![part(21), part(22)];
        assert_eq!(example().apply(&mut elements), vec!["Slottet, tag"]);
        assert_eq!(elements[0].tags()["roof:colour"], "#94969a");
        assert_eq!(elements[0].tags()["roof:material"], "copper");
        assert_eq!(elements[1].tags()["roof:colour"], "#46323c");
    }

    #[test]
    fn an_added_pylon_stands_inside_its_bbox_only() {
        let args = <Args as clap::Parser>::try_parse_from([
            "arnis",
            "--bbox",
            "54.9550,11.8580,54.9900,11.8860",
            "--output-dir",
            ".",
        ])
        .expect("args");
        let bbox = LLBBox::new(54.955, 11.858, 54.99, 11.886).expect("bbox");
        let pylons = example().added_pylons(&args, bbox);
        assert_eq!(pylons.len(), 1);
        let tags = pylons[0].tags();
        assert_eq!(tags["bridge:support"], "pylon");
        assert_eq!(tags["height"], "102");
        assert!(central_stays(tags) && !diamond_pylon(tags), "{tags:?}");
        let away = LLBBox::new(55.6, 12.5, 55.61, 12.51).expect("bbox");
        assert!(example().added_pylons(&args, away).is_empty());
    }

    #[test]
    fn an_added_ground_copies_the_outline_under_its_own_id() {
        let castle = way(31, &[("historic", "castle"), ("wikidata", "Q2")]);
        let grounds = example().added_grounds(&[castle, way(32, &[("landuse", "grass")])]);
        assert_eq!(grounds.len(), 1);
        let ProcessedElement::Way(ward) = &grounds[0] else {
            panic!("not a way");
        };
        // An id of its own, so the landmark that takes the outline leaves the ground.
        assert_ne!(ward.id, 31);
        assert_eq!(ward.tags.get("landuse").map(String::as_str), Some("grass"));
        assert!(!ward.tags.contains_key("wikidata"));
    }

    #[test]
    fn only_buildings_are_landmarks() {
        let mut elements = vec![way(1, &[("amenity", "theatre"), ("wikidata", "Q1")])];
        assert!(example().apply(&mut elements).is_empty());
        assert!(!elements[0].tags().contains_key("building:colour"));
    }

    #[test]
    fn without_a_folder_nothing_changes() {
        let mut elements = vec![way(1, &[("building", "yes"), ("wikidata", "Q1")])];
        assert!(Corrections::default().apply(&mut elements).is_empty());
    }

    #[test]
    fn an_unknown_field_or_version_is_refused() {
        assert!(Corrections::parse(r#"{"version": 2}"#).is_err());
        assert!(Corrections::parse(r#"{"version": 1, "colours": []}"#).is_err());
    }
}
