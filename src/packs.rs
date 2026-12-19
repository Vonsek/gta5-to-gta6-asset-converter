//! Vehicle and clothing pack audit from file names and XML `.meta` text. Binary resources are
//! decoded by the inventory; nothing here infers a binary layout. Matches are by name only.
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

use crate::codec::joaat::joaat_lower;

/// Largest `.meta` text read.
pub const MAX_META_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MetaKind {
    Vehicles,
    Handling,
    Variations,
    Carcols,
    Apparel,
    Other,
}

/// Classify a `.meta` by its XML root element, never by file name.
pub fn classify(text: &str) -> MetaKind {
    match root_tag(text) {
        Some("CVehicleModelInfo__InitDataList") => MetaKind::Vehicles,
        Some("CHandlingDataMgr") => MetaKind::Handling,
        Some("CVehicleModelInfoVariation") => MetaKind::Variations,
        Some("CVehicleModelInfoVarGlobal") => MetaKind::Carcols,
        Some("ShopPedApparel") => MetaKind::Apparel,
        _ => MetaKind::Other,
    }
}

fn root_tag(text: &str) -> Option<&str> {
    let mut rest = text.trim_start_matches('\u{feff}');
    loop {
        rest = rest.trim_start();
        if let Some(r) = rest.strip_prefix("<?") {
            rest = &r[r.find("?>")? + 2..];
        } else if let Some(r) = rest.strip_prefix("<!--") {
            rest = &r[r.find("-->")? + 3..];
        } else {
            break;
        }
    }
    let body = rest.strip_prefix('<')?;
    let end = body.find(|c: char| c.is_whitespace() || c == '>' || c == '/')?;
    Some(&body[..end]).filter(|name| !name.is_empty())
}

/// Trimmed text of every `<tag>value</tag>` holding no nested markup (at most 64 bytes).
fn values<'a>(text: &'a str, tag: &str) -> Vec<&'a str> {
    let (open, close) = (format!("<{tag}>"), format!("</{tag}>"));
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(a) = rest.find(&open) {
        let from = a + open.len();
        let Some(len) = rest[from..].find(&close) else {
            break;
        };
        let v = rest[from..from + len].trim();
        if !v.is_empty() && !v.contains('<') && v.len() <= 64 {
            out.push(v);
        }
        rest = &rest[from + len + close.len()..];
    }
    out
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Vehicle {
    pub model: String,
    pub txd: String,
    pub handling: String,
    pub game_name: String,
    pub kind: String,
    pub class: String,
}

/// Entries of a `CVehicleModelInfo__InitDataList`: each `<modelName>` starts one, and its other
/// fields are the first matching tags before the next `<modelName>`.
pub fn vehicles(text: &str) -> Vec<Vehicle> {
    let starts: Vec<usize> = text.match_indices("<modelName>").map(|(i, _)| i).collect();
    let mut out = Vec::new();
    for (n, &start) in starts.iter().enumerate() {
        let seg = &text[start..starts.get(n + 1).copied().unwrap_or(text.len())];
        let field = |tag: &str| {
            values(seg, tag)
                .first()
                .map(|v| v.to_string())
                .unwrap_or_default()
        };
        out.push(Vehicle {
            model: field("modelName").to_ascii_lowercase(),
            txd: field("txdName").to_ascii_lowercase(),
            handling: field("handlingId").to_ascii_lowercase(),
            game_name: field("gameName"),
            kind: field("type"),
            class: field("vehicleClass"),
        });
    }
    out.retain(|v| !v.model.is_empty());
    out
}

const COMPONENTS: [&str; 12] = [
    "head", "berd", "hair", "uppr", "lowr", "hand", "feet", "teef", "accs", "task", "decl", "jbib",
];
const PROPS: [&str; 11] = [
    "head", "eyes", "ears", "mouth", "lhand", "rhand", "lwrist", "rwrist", "hip", "lfoot", "rfoot",
];

/// `(prefix, prop, slot, index)` identifying one clothing drawable and its textures.
pub type Piece = (String, bool, String, u16);

/// Parse a clothing drawable (`.ydd`) or diffuse texture (`.ytd`) name. Add-on packs use
/// `<ped>_<dlc>^jbib_000_u` and `<ped>_p_<dlc>^p_head_000`; base folders omit the prefix,
/// so the parent folder stands in for it.
pub fn clothing(stem: &str, parent: &str, texture: bool) -> Option<Piece> {
    let (prefix, body) = stem.rsplit_once('^').unwrap_or((parent, stem));
    let tokens: Vec<&str> = body.split('_').collect();
    let prop = tokens.first() == Some(&"p");
    let (slot, rest) = if prop {
        (*tokens.get(1)?, tokens.get(2..)?)
    } else {
        (*tokens.first()?, tokens.get(1..)?)
    };
    if !(if prop { &PROPS[..] } else { &COMPONENTS[..] }).contains(&slot) {
        return None;
    }
    let number = |t: &str| {
        (t.len() == 3 && t.bytes().all(|b| b.is_ascii_digit())).then(|| t.parse().ok())?
    };
    let index = match (texture, prop, rest) {
        (false, false, [n, "u" | "r"]) | (false, true, [n]) => number(n)?,
        (true, _, ["diff", n, letter, tail @ ..])
            if letter.len() == 1
                && letter.bytes().all(|b| b.is_ascii_lowercase())
                && (tail.is_empty() || (!prop && tail.len() == 1 && tail[0].len() == 3)) =>
        {
            number(n)?
        }
        _ => return None,
    };
    Some((prefix.to_owned(), prop, slot.to_owned(), index))
}

/// Everything the pack audit needs from one inventory walk, all names lower case.
#[derive(Default)]
pub struct Pack {
    /// `(extension, stem, parent folder)`.
    pub files: BTreeSet<(String, String, String)>,
    pub metas: Vec<(MetaKind, String)>,
    /// `(extension, stem)` to decoded `(drawables, textures)`.
    pub decoded: BTreeMap<(String, String), (usize, usize)>,
}

fn yes(b: bool) -> &'static str {
    if b { "yes" } else { "no" }
}

fn issues(list: &[&str]) -> String {
    if list.is_empty() {
        "-".into()
    } else {
        list.join(",")
    }
}

impl Pack {
    fn has(&self, ext: &str, stem: &str) -> bool {
        self.files
            .range((ext.to_owned(), stem.to_owned(), String::new())..)
            .next()
            .is_some_and(|(e, s, _)| e == ext && s == stem)
    }

    fn stems(&self, ext: &str) -> impl Iterator<Item = (&str, &str)> {
        self.files
            .iter()
            .filter(move |(e, _, _)| e == ext)
            .map(|(_, s, p)| (s.as_str(), p.as_str()))
    }

    fn texts(&self, kind: MetaKind) -> impl Iterator<Item = &str> {
        self.metas
            .iter()
            .filter(move |(k, _)| *k == kind)
            .map(|(_, t)| t.as_str())
    }

    /// `vehicles.tsv` plus `(vehicles, vehicles without a local .yft)`. `archetypes` holds the
    /// asset hashes of local map definitions, so a breakable prop `.yft` is not an orphan.
    pub fn vehicles(&self, archetypes: &BTreeSet<u32>) -> (String, [usize; 2]) {
        let handling: BTreeSet<String> = self
            .texts(MetaKind::Handling)
            .flat_map(|t| values(t, "handlingName"))
            .map(str::to_ascii_lowercase)
            .collect();
        let variations: BTreeSet<String> = self
            .texts(MetaKind::Variations)
            .flat_map(|t| values(t, "modelName"))
            .map(str::to_ascii_lowercase)
            .collect();
        let mut rows = String::from(
            "row\tmodel\tgame_name\ttype\tclass\thandling_id\ttxd\tyft\tyft_hi\tyft_textures\tytd\thandling_local\tvariation\tissues\n",
        );
        let mut seen = BTreeSet::new();
        let mut stats = [0; 2];
        for v in self.texts(MetaKind::Vehicles).flat_map(vehicles) {
            let txd = if v.txd.is_empty() { &v.model } else { &v.txd };
            let yft = self.has("yft", &v.model);
            let embedded = self
                .decoded
                .get(&("yft".into(), v.model.clone()))
                .map(|d| d.1);
            let ytd = self.has("ytd", txd);
            let mut found = Vec::new();
            if !seen.insert(v.model.clone()) {
                found.push("duplicate_model");
            }
            if !yft {
                found.push("missing_yft");
                stats[1] += 1;
            }
            if !ytd && embedded.unwrap_or(0) == 0 {
                found.push("missing_txd");
            }
            stats[0] += 1;
            let handling_local = if v.handling.is_empty() {
                "-"
            } else {
                yes(handling.contains(&v.handling))
            };
            writeln!(
                rows,
                "vehicle\t{}\t{}\t{}\t{}\t{}\t{txd}\t{}\t{}\t{}\t{}\t{handling_local}\t{}\t{}",
                v.model,
                v.game_name,
                v.kind,
                v.class,
                v.handling,
                yes(yft),
                yes(self.has("yft", &format!("{}_hi", v.model))),
                embedded.map_or("-".into(), |n| n.to_string()),
                yes(ytd),
                yes(variations.contains(&v.model)),
                issues(&found)
            )
            .unwrap();
        }
        let referenced: BTreeSet<String> = self
            .texts(MetaKind::Vehicles)
            .flat_map(vehicles)
            .flat_map(|v| [v.handling, v.model])
            .collect();
        for (stem, _) in self.stems("yft") {
            let base = stem.strip_suffix("_hi").unwrap_or(stem);
            if !seen.contains(base) && !archetypes.contains(&joaat_lower(stem)) {
                writeln!(rows, "orphan_yft\t{stem}\t-\t-\t-\t-\t-\tyes\t-\t-\t-\t-\t-\tyft_without_vehicle_meta").unwrap();
            }
        }
        for name in handling.iter().filter(|h| !referenced.contains(*h)) {
            writeln!(rows, "unused_handling\t-\t-\t-\t-\t{name}\t-\t-\t-\t-\t-\tyes\t-\thandling_without_vehicle").unwrap();
        }
        for model in variations.iter().filter(|m| !seen.contains(*m)) {
            writeln!(rows, "unused_variation\t{model}\t-\t-\t-\t-\t-\t-\t-\t-\t-\t-\tyes\tvariation_without_vehicle").unwrap();
        }
        (rows, stats)
    }

    /// `clothing.tsv` plus `(drawables, drawables without a diffuse texture)`.
    pub fn clothing(&self) -> (String, [usize; 2]) {
        let mut drawables: BTreeMap<Piece, Vec<&str>> = BTreeMap::new();
        for (stem, parent) in self.stems("ydd") {
            if let Some(piece) = clothing(stem, parent, false) {
                drawables.entry(piece).or_default().push(stem);
            }
        }
        let mut textures: BTreeMap<Piece, usize> = BTreeMap::new();
        for (stem, parent) in self.stems("ytd") {
            if let Some(piece) = clothing(stem, parent, true) {
                *textures.entry(piece).or_default() += 1;
            }
        }
        let mut rows = String::from(
            "row\tprefix\tkind\tslot\tindex\tydd\tdrawables_in_ydd\ttextures\tissues\n",
        );
        let mut stats = [0; 2];
        for (piece, stems) in &drawables {
            let (prefix, prop, slot, index) = piece;
            let count = textures.get(piece).copied().unwrap_or(0);
            let mut found = Vec::new();
            if count == 0 {
                found.push("no_texture");
                stats[1] += 1;
            }
            if stems.len() > 1 {
                found.push("duplicate_drawable");
            }
            if *index > 0
                && !drawables.contains_key(&(prefix.clone(), *prop, slot.clone(), index - 1))
            {
                found.push("index_gap_before");
            }
            let decoded: Vec<String> = stems
                .iter()
                .map(|s| {
                    self.decoded
                        .get(&("ydd".into(), (*s).to_owned()))
                        .map_or("-".into(), |d| d.0.to_string())
                })
                .collect();
            stats[0] += 1;
            writeln!(
                rows,
                "drawable\t{prefix}\t{}\t{slot}\t{index:03}\t{}\t{}\t{count}\t{}",
                if *prop { "prop" } else { "component" },
                stems.join("|"),
                decoded.join("|"),
                issues(&found)
            )
            .unwrap();
        }
        for ((prefix, prop, slot, index), count) in &textures {
            if !drawables.contains_key(&(prefix.clone(), *prop, slot.clone(), *index)) {
                writeln!(
                    rows,
                    "texture\t{prefix}\t{}\t{slot}\t{index:03}\t-\t-\t{count}\ttexture_without_drawable",
                    if *prop { "prop" } else { "component" }
                )
                .unwrap();
            }
        }
        for text in self.texts(MetaKind::Apparel) {
            let first = |tag| values(text, tag).first().map(|v| v.to_ascii_lowercase());
            let (Some(ped), Some(dlc)) = (first("pedName"), first("dlcName")) else {
                writeln!(
                    rows,
                    "apparel_meta\t-\t-\t-\t-\t-\t-\t-\tmissing_ped_or_dlc_name"
                )
                .unwrap();
                continue;
            };
            let prefix = format!("{ped}_{dlc}");
            let props = format!("{ped}_p_{dlc}");
            let mut found = Vec::new();
            if !self.has("ymt", &prefix) {
                found.push("no_ymt");
            }
            if !drawables
                .keys()
                .any(|(p, _, _, _)| *p == prefix || *p == props)
            {
                found.push("no_drawables");
            }
            writeln!(
                rows,
                "apparel_meta\t{prefix}\t-\t-\t-\t-\t-\t-\t{}",
                issues(&found)
            )
            .unwrap();
        }
        (rows, stats)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_meta_by_root_element() {
        let head = "\u{feff}<?xml version=\"1.0\"?>\n<!-- pack -->\n";
        assert_eq!(
            classify(&format!("{head}<CHandlingDataMgr>")),
            MetaKind::Handling
        );
        assert_eq!(
            classify("<CVehicleModelInfo__InitDataList>"),
            MetaKind::Vehicles
        );
        assert_eq!(
            classify("<CVehicleModelInfoVariation/>"),
            MetaKind::Variations
        );
        assert_eq!(classify("<ShopPedApparel x=\"1\">"), MetaKind::Apparel);
        assert_eq!(classify("handling.meta"), MetaKind::Other);
        assert_eq!(classify("<?xml unterminated"), MetaKind::Other);
    }

    #[test]
    fn parses_vehicle_entries() {
        let text = "<CVehicleModelInfo__InitDataList><InitDatas><Item><modelName>MyCar</modelName><txdName>mycar_tex</txdName><handlingId>MYCAR</handlingId><gameName>MYCAR</gameName><type>VEHICLE_TYPE_CAR</type><vehicleClass>VC_SPORT</vehicleClass></Item><Item><modelName>other</modelName></Item></InitDatas></CVehicleModelInfo__InitDataList>";
        let list = vehicles(text);
        assert_eq!(list.len(), 2);
        assert_eq!(
            (
                list[0].model.as_str(),
                list[0].txd.as_str(),
                list[0].handling.as_str()
            ),
            ("mycar", "mycar_tex", "mycar")
        );
        assert_eq!(list[1].txd, "");
    }

    #[test]
    fn parses_clothing_names() {
        let piece = |p: &str, prop, s: &str, i| Some((p.to_owned(), prop, s.to_owned(), i));
        let pre = "mp_m_freemode_01_mp_m_pack";
        assert_eq!(
            clothing(&format!("{pre}^jbib_003_u"), "x", false),
            piece(pre, false, "jbib", 3)
        );
        assert_eq!(
            clothing(&format!("{pre}^jbib_diff_003_a_uni"), "x", true),
            piece(pre, false, "jbib", 3)
        );
        assert_eq!(
            clothing("p_head_010", "mp_f_freemode_01_p", false),
            piece("mp_f_freemode_01_p", true, "head", 10)
        );
        assert_eq!(
            clothing("p_head_diff_010_c", "x", true),
            piece("x", true, "head", 10)
        );
        for bad in [
            "jbib_3_u",
            "jbib_003",
            "coat_000_u",
            "p_head_010_u",
            "jbib_diff_003_a_uni",
        ] {
            assert_eq!(clothing(bad, "x", false), None, "{bad}");
        }
        assert_eq!(clothing("p_head_diff_010_c_uni", "x", true), None);
    }

    #[test]
    fn audits_vehicle_and_clothing_packs() {
        let mut pack = Pack::default();
        for (ext, stem, parent) in [
            ("yft", "mycar", "stream"),
            ("yft", "mycar_hi", "stream"),
            ("ytd", "mycar", "stream"),
            ("yft", "lonely", "stream"),
            ("yft", "breakable", "stream"),
            ("ydd", "ped_pack^jbib_000_u", "stream"),
            ("ydd", "ped_pack^jbib_002_u", "stream"),
            ("ytd", "ped_pack^jbib_diff_000_a_uni", "stream"),
            ("ytd", "ped_pack^lowr_diff_001_a_uni", "stream"),
            ("ymt", "ped_pack", "stream"),
        ] {
            pack.files.insert((ext.into(), stem.into(), parent.into()));
        }
        pack.decoded
            .insert(("ydd".into(), "ped_pack^jbib_000_u".into()), (1, 0));
        pack.metas.push((MetaKind::Vehicles, "<modelName>mycar</modelName><handlingId>MYCAR</handlingId><modelName>ghost</modelName><txdName>ghost</txdName>".into()));
        pack.metas.push((
            MetaKind::Handling,
            "<handlingName>MYCAR</handlingName><handlingName>SPARE</handlingName>".into(),
        ));
        pack.metas
            .push((MetaKind::Variations, "<modelName>mycar</modelName>".into()));
        pack.metas.push((
            MetaKind::Apparel,
            "<pedName>ped</pedName><dlcName>pack</dlcName>".into(),
        ));
        let (table, stats) = pack.vehicles(&BTreeSet::from([joaat_lower("breakable")]));
        assert_eq!(stats, [2, 1]);
        assert!(
            table.contains("vehicle\tmycar\t\t\t\tmycar\tmycar\tyes\tyes\t-\tyes\tyes\tyes\t-"),
            "{table}"
        );
        assert!(
            table.contains(
                "vehicle\tghost\t\t\t\t\tghost\tno\tno\t-\tno\t-\tno\tmissing_yft,missing_txd"
            ),
            "{table}"
        );
        assert!(table.contains("orphan_yft\tlonely\t"));
        assert!(!table.contains("breakable") && !table.contains("orphan_yft\tmycar"));
        assert!(table.contains("unused_handling\t-\t-\t-\t-\tspare\t"));
        let (table, stats) = pack.clothing();
        assert_eq!(stats, [2, 1]);
        assert!(
            table
                .contains("drawable\tped_pack\tcomponent\tjbib\t000\tped_pack^jbib_000_u\t1\t1\t-"),
            "{table}"
        );
        assert!(
            table.contains("jbib\t002\tped_pack^jbib_002_u\t-\t0\tno_texture,index_gap_before"),
            "{table}"
        );
        assert!(table.contains(
            "texture\tped_pack\tcomponent\tlowr\t001\t-\t-\t1\ttexture_without_drawable"
        ));
        assert!(
            table.contains("apparel_meta\tped_pack\t-\t-\t-\t-\t-\t-\t-"),
            "{table}"
        );
    }
}
