// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Recognises the packages of a release in the next one, although their names
//! contain versions and sometimes change.

use std::{
    collections::{BTreeSet, HashMap},
    hash::Hash,
};

use crate::Format;

/// A package, as far as it matters here.
pub(crate) struct Named {
    pub name: String,
    pub systems: BTreeSet<(Format, String)>,
}

/// Pairs of packages, then those that only the old release has, and those that only
/// the new one has. All of them are indices.
type Pairs = (Vec<(usize, usize)>, Vec<usize>, Vec<usize>);

pub(crate) fn pairs(old: &[Named], new: &[Named]) -> Pairs {
    if let ([_], [_]) = (old, new) {
        // Whoever names two files means these, whatever they are called.
        return (vec![(0, 0)], Vec::new(), Vec::new());
    }
    let mut found = Vec::new();
    let mut gone: Vec<usize> = (0..old.len()).collect();
    let mut added: Vec<usize> = (0..new.len()).collect();
    take(&mut found, &mut gone, &mut added, |of_old, index| {
        let all = if of_old { old } else { new };
        without_versions(&all[index].name)
    });
    // Nobody has so many. A hostile package could take hours.
    if gone.len().saturating_mul(added.len()) <= 1 << 20 {
        by_words(old, new, &mut found, &mut gone, &mut added);
    }
    found.sort_unstable();
    (found, gone, added)
}

/// Takes out what has the same key as exactly one of the others. `key` gets whether
/// the index is one of the old release.
pub(crate) fn take<K: Hash + Eq>(
    found: &mut Vec<(usize, usize)>,
    gone: &mut Vec<usize>,
    added: &mut Vec<usize>,
    key: impl Fn(bool, usize) -> K,
) {
    let mut keys: HashMap<K, (Vec<usize>, Vec<usize>)> = HashMap::new();
    for index in gone.iter() {
        keys.entry(key(true, *index)).or_default().0.push(*index);
    }
    for index in added.iter() {
        keys.entry(key(false, *index)).or_default().1.push(*index);
    }
    let pairs: Vec<_> = (keys.into_values())
        .filter_map(|both| match (both.0.as_slice(), both.1.as_slice()) {
            ([old], [new]) => Some((*old, *new)),
            _ => None,
        })
        .collect();
    remove(&pairs, gone, added);
    found.extend(pairs);
}

fn remove(pairs: &[(usize, usize)], gone: &mut Vec<usize>, added: &mut Vec<usize>) {
    let old: BTreeSet<usize> = pairs.iter().map(|pair| pair.0).collect();
    let new: BTreeSet<usize> = pairs.iter().map(|pair| pair.1).collect();
    gone.retain(|index| !old.contains(index));
    added.retain(|index| !new.contains(index));
}

/// Takes out those that have the most words in common. If two are equally close,
/// none of them is taken: no answer is better than a wrong one.
fn by_words(
    old: &[Named],
    new: &[Named],
    found: &mut Vec<(usize, usize)>,
    gone: &mut Vec<usize>,
    added: &mut Vec<usize>,
) {
    let words = |all: &[Named], indices: &[usize]| -> HashMap<usize, Words> {
        let words = indices.iter().map(|i| (*i, Words::of(&all[*i].name)));
        words.collect()
    };
    let (old_words, new_words) = (words(old, gone), words(new, added));
    let mut scores: HashMap<(usize, usize), usize> = HashMap::new();
    for (i, a) in &old_words {
        for (j, b) in &new_words {
            let score = a.score(b) * common(&old[*i].systems, &new[*j].systems) / 1000;
            if score >= 500 {
                scores.insert((*i, *j), score);
            }
        }
    }
    loop {
        // The best of each side, unless there are two of them.
        let best = |own: fn(&(usize, usize)) -> usize| {
            let mut best: HashMap<usize, (usize, Option<(usize, usize)>)> = HashMap::new();
            for (pair, score) in &scores {
                let entry = best.entry(own(pair)).or_insert((*score, Some(*pair)));
                if *score > entry.0 {
                    *entry = (*score, Some(*pair));
                } else if *score == entry.0 && entry.1 != Some(*pair) {
                    entry.1 = None;
                }
            }
            best
        };
        let (of_old, of_new) = (best(|pair| pair.0), best(|pair| pair.1));
        let is_best = |pair: &(usize, usize)| {
            of_new
                .get(&pair.1)
                .is_some_and(|best| best.1 == Some(*pair))
        };
        let pairs: Vec<_> = of_old.values().filter_map(|best| best.1).collect();
        let pairs: Vec<_> = pairs.into_iter().filter(is_best).collect();
        if pairs.is_empty() {
            return;
        }
        remove(&pairs, gone, added);
        for (i, j) in &pairs {
            scores.retain(|pair, _| pair.0 != *i && pair.1 != *j);
        }
        found.extend(pairs);
    }
}

struct Words {
    all: BTreeSet<String>,
    /// Such as `.tar.gz`.
    ending: String,
}

impl Words {
    fn of(name: &str) -> Self {
        let name = without_versions(name).to_ascii_lowercase();
        // Otherwise, this would be two words.
        let name = name.replace("x86_64", "x64").replace("x86-64", "x64");
        let start = name.rfind('/').map_or(0, |slash| slash + 1);
        let end = (name[start..].find(".tar."))
            .or_else(|| name[start..].rfind('.'))
            .map_or(name.len(), |dot| start + dot);
        let (name, ending) = name.split_at(end);
        let words = name.split(|c: char| !c.is_ascii_alphanumeric());
        Self {
            all: (words.filter(|word| !word.is_empty()))
                .map(|word| usual_name(word).to_owned())
                .collect(),
            ending: ending.to_owned(),
        }
    }

    fn score(&self, other: &Self) -> usize {
        match self.ending == other.ending {
            true => common(&self.all, &other.all),
            false => 0,
        }
    }
}

/// How much two sets have in common, from 0 to 1000.
fn common<T: Ord>(a: &BTreeSet<T>, b: &BTreeSet<T>) -> usize {
    let shared = a.intersection(b).count();
    (shared * 1000)
        .checked_div(a.len() + b.len() - shared)
        .unwrap_or(0)
}

/// Projects change between these.
fn usual_name(word: &str) -> &str {
    match word {
        "amd64" | "win64" => "x64",
        "aarch64" => "arm64",
        "i386" | "i586" | "i686" | "win32" => "x86",
        "darwin" | "mac" | "osx" => "macos",
        _ => word,
    }
}

/// Replaces versions with at least one dot, such as `v1.2.3-rc.1`, by `#`. Single
/// numbers can mean something else, such as the version of Python.
pub(crate) fn without_versions(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut rest = name;
    let mut in_word = false;
    while let Some(first) = rest.chars().next() {
        if !in_word && let Some(length) = version(rest) {
            out.push('#');
            rest = &rest[length..];
            continue;
        }
        in_word = first.is_ascii_alphanumeric();
        out.push(first);
        rest = &rest[first.len_utf8()..];
    }
    out
}

/// The length of the version at the beginning.
fn version(text: &str) -> Option<usize> {
    let digits = |text: &str| text.bytes().take_while(u8::is_ascii_digit).count();
    let ends = |at: usize| !text[at..].starts_with(|c: char| c.is_ascii_alphanumeric());
    let mut at = usize::from(text.starts_with(['v', 'V']));
    let mut numbers = 0;
    loop {
        let length = digits(&text[at..]);
        if length == 0 {
            break;
        }
        at += length;
        numbers += 1;
        if text[at..].starts_with('.') && digits(&text[at + 1..]) > 0 {
            at += 1;
        } else {
            break;
        }
    }
    if numbers < 2 {
        return None;
    }
    let after = text[at..].trim_start_matches(['-', '+', '.']);
    let skipped = text.len() - at - after.len();
    let stage = [
        "alpha", "beta", "dev", "nightly", "post", "preview", "rc", "a", "b",
    ];
    if let Some(stage) = stage.iter().find(|stage| {
        let start = after.get(..stage.len());
        skipped < 2 && start.is_some_and(|start| start.eq_ignore_ascii_case(stage))
    }) {
        let mut end = at + skipped + stage.len();
        let dot = usize::from(text[end..].starts_with('.'));
        let number = digits(&text[end + dot..]);
        if number > 0 {
            end += dot + number;
        }
        if ends(end) {
            return Some(end);
        }
    }
    ends(at).then_some(at)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_versions_in_names() {
        for (name, without) in [
            (
                "bat-v0.27.0-x86_64.tar.gz/bat-v0.27.0/bat",
                "bat-#-x86_64.tar.gz/bat-#/bat",
            ),
            ("a-1.0rc1.zip", "a-#.zip"),
            ("a-1.0-rc.2-win.zip", "a-#-win.zip"),
            ("a_1.0.0-beta_amd64.deb", "a_#_amd64.deb"),
            ("a-1.0-1.el8.x86_64.rpm", "a-#-1.el8.x86_64.rpm"),
            ("a-1.0-arm64.zip", "a-#-arm64.zip"),
            ("KeePassXC-2.8.0-1.AppImage", "KeePassXC-#-1.AppImage"),
            ("a-1.0-py3.12-cp312.whl", "a-#-py3.12-cp312.whl"),
            ("a5.7z", "a5.7z"),
            ("ä1.2/1.2ä", "ä#/#ä"),
        ] {
            assert_eq!(without_versions(name), without);
        }
    }

    fn found(old: &[(&str, Format, &str)], new: &[(&str, Format, &str)]) -> Vec<(usize, usize)> {
        let named = |all: &[(&str, Format, &str)]| -> Vec<Named> {
            let one = |(name, format, arch): &(&str, Format, &str)| Named {
                name: (*name).to_owned(),
                systems: [(*format, (*arch).to_owned())].into(),
            };
            all.iter().map(one).collect()
        };
        pairs(&named(old), &named(new)).0
    }

    /// The names are those of real releases.
    #[test]
    fn recognises_packages_with_new_names() {
        use Format::{Elf, Pe};
        let old = [
            ("KeePassXC-2.7.12-Win64-LegacyWindows.zip", Pe, "x86_64"),
            ("KeePassXC-2.7.12-Win64.zip", Pe, "x86_64"),
            ("KeePassXC-2.7.12-x86_64.AppImage", Elf, "x86_64"),
        ];
        let new = [
            ("KeePassXC-2.8.0-1-x86_64.AppImage", Elf, "x86_64"),
            ("KeePassXC-2.8.0-ARM64.zip", Pe, "arm64"),
            ("KeePassXC-2.8.0-x64.zip", Pe, "x86_64"),
            ("KeePassXC-2.8.0-x86_64.AppImage", Elf, "x86_64"),
        ];
        assert_eq!(found(&old, &new), [(1, 2), (2, 3)]);

        let old = [
            ("z-27.2.0-pp310-pypy310_pp73-win_amd64.whl", Pe, "x86_64"),
            ("z-27.2.0-pp311-pypy311_pp73-win_amd64.whl", Pe, "x86_64"),
        ];
        let new = [
            ("z-27.3.0-pp311-pypy311_pp80-win_amd64.whl", Pe, "x86_64"),
            ("z-27.3.0-pp312-pypy312_pp80-win_amd64.whl", Pe, "x86_64"),
        ];
        assert_eq!(found(&old, &new), [(1, 0)]);
    }

    #[test]
    fn does_not_guess() {
        use Format::Pe;
        let old = [("a-1.0-x-win.zip", Pe, "x86_64"), ("b.zip", Pe, "i386")];
        let new = [
            ("a-1.1-y-win.zip", Pe, "x86_64"),
            ("a-1.1-z-win.zip", Pe, "x86_64"),
            ("c.zip", Pe, "i386"),
        ];
        assert_eq!(found(&old, &new), []);
        // Two files on the command line belong together.
        assert_eq!(found(&old[..1], &new[2..]), [(0, 0)]);
    }
}
