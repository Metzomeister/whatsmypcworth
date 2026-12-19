//! A small built-in table of very common parts and their ZOL ids, so the most frequent
//! lookups cost no request at all. Every id and name below was read live from ZOL during the
//! research (research/china/NOTES.md §1.4 and the verification table).

use crate::list::{model_tokens, tokens};
use crate::urls::index_url;

/// One known product.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Known {
    pub id: u64,
    pub category: &'static str,
    /// The product's name on ZOL (`h1`).
    pub title: &'static str,
    /// English words that must all occur in a query (as produced by [`tokens`]).
    pub keys: &'static [&'static str],
    /// Manufacturer part number, when one product has exactly one.
    pub mpn: Option<&'static str>,
}

impl Known {
    pub fn url(&self) -> String {
        index_url(self.category, self.id)
    }
}

/// The table.
pub const KNOWN: &[Known] = &[
    Known { id: 1342305, category: "cpu", title: "AMD Ryzen 5 5600X", keys: &["ryzen 5 5600x"], mpn: None },
    Known { id: 1403088, category: "cpu", title: "AMD Ryzen 5 5600", keys: &["ryzen 5 5600"], mpn: None },
    Known { id: 1338644, category: "cpu", title: "Intel 酷睿 i5 12400F", keys: &["i5 12400f"], mpn: None },
    Known {
        id: 1338749,
        category: "vga",
        title: "微星GeForce RTX 3070 GAMING X TRIO",
        keys: &["msi rtx 3070 gaming x trio"],
        mpn: None,
    },
    Known {
        id: 1350373,
        category: "vga",
        title: "技嘉GeForce RTX 3060 Ti GAMING OC",
        keys: &["gigabyte rtx 3060 ti gaming oc"],
        mpn: None,
    },
    Known {
        id: 1176570,
        category: "memory",
        title: "海盗船复仇者LPX 16GB DDR4 3200（CMK16GX4M2B3200C16）",
        keys: &[],
        mpn: Some("CMK16GX4M2B3200C16"),
    },
    Known {
        id: 1252431,
        category: "solid_state_drive",
        title: "三星970 EVO Plus NVMe M.2（1TB）",
        keys: &["samsung 970 evo plus 1tb"],
        mpn: Some("MZ-V7S1T0BW"),
    },
    Known {
        id: 1205383,
        category: "solid_state_drive",
        title: "英睿达MX500 SATA（1TB）",
        keys: &["crucial mx500 1tb"],
        mpn: Some("CT1000MX500SSD1"),
    },
    Known {
        id: 1211351,
        category: "hard_drives",
        title: "希捷BarraCuda 2TB 7200转 256MB SATA3（ST2000DM008）",
        keys: &[],
        mpn: Some("ST2000DM008"),
    },
    Known {
        id: 1327733,
        category: "motherboard",
        title: "华硕ROG STRIX B550-F GAMING",
        keys: &["rog strix b550 f gaming"],
        mpn: None,
    },
    Known {
        id: 1325512,
        category: "motherboard",
        title: "华硕ROG STRIX B550-F GAMING (WI-FI)",
        keys: &["rog strix b550 f gaming wifi"],
        mpn: None,
    },
    Known {
        id: 1327581,
        category: "motherboard",
        title: "微星MAG B550 TOMAHAWK",
        keys: &["mag b550 tomahawk"],
        mpn: None,
    },
    Known {
        id: 1257864,
        category: "power",
        title: "be quiet! STRAIGHT POWER 11 750W",
        keys: &["straight power 11 750w"],
        mpn: None,
    },
    Known { id: 1137355, category: "power", title: "海盗船RM750x", keys: &["corsair rm750x"], mpn: None },
];

/// Words that name a different variant of the same model; a query containing one only matches
/// an entry that has it too (`RTX 3070 Ti` is not `RTX 3070`, `B550-F WIFI` not `B550-F`).
const VARIANT_WORDS: &[&str] =
    &["ti", "super", "xt", "xtx", "x3d", "pro", "plus", "wifi", "max", "ultra", "lite", "oc"];

fn alnum_upper(text: &str) -> String {
    text.chars().filter(char::is_ascii_alphanumeric).map(|c| c.to_ascii_uppercase()).collect()
}

/// Entries of `category` matching the query: by part number (a query word equal to the
/// entry's MPN, separators ignored), or because every word of one of its keys occurs in the
/// query while the query names no other model number or variant than the entry.
pub fn lookup(category: &str, query: &str) -> Vec<&'static Known> {
    let query_tokens = tokens(query);
    let query_alnum: Vec<String> = query.split_whitespace().map(alnum_upper).collect();
    KNOWN
        .iter()
        .filter(|k| k.category == category)
        .filter(|k| {
            if let Some(mpn) = k.mpn {
                let mpn = alnum_upper(mpn);
                if query_alnum.contains(&mpn) {
                    return true;
                }
            }
            let mut entry_tokens: Vec<String> = tokens(k.title);
            for key in k.keys {
                entry_tokens.extend(tokens(key));
            }
            let key_hit = k.keys.iter().any(|key| tokens(key).iter().all(|w| query_tokens.contains(w)));
            key_hit
                && model_tokens(&query_tokens).iter().all(|m| entry_tokens.iter().any(|t| t == m))
                && query_tokens.iter().filter(|w| VARIANT_WORDS.contains(&w.as_str())).all(|w| entry_tokens.contains(w))
        })
        .collect()
}
