//! Whoever gets a copy of Rustgres must get the licences of the libraries in it. This test
//! collects those of the server into `web/licenses-server.txt`, and `web/licenses.ts` adds
//! those of the interface when it is built. The texts come from the packages themselves.
//! `server/licenses/` holds those that no package contains, each with where it is from.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::Command;
use std::{env, fs};

const LIST: &str = "../web/licenses-server.txt";
const REWRITE: &str = "docker compose -f compose.test.yaml run --rm -e UPDATE_LICENSES=1 \
                       cargo test --locked --test licenses";

/// The platforms of the image. The list is for all of them, so it is the same everywhere.
const TARGETS: [&str; 2] = ["x86_64-unknown-linux-musl", "aarch64-unknown-linux-musl"];

/// The licences that a library may have, each with words that only its text contains. Where a
/// library offers a choice, the first of them is taken: MIT, then those that ask for least.
const ACCEPTED: [(&str, &str); 9] = [
    ("MIT", "The above copyright notice and this permission notice"),
    ("MIT-0", "MIT No Attribution"),
    ("BSL-1.0", "Boost Software License"),
    ("Zlib", "Altered source versions must be plainly marked"),
    ("ISC", "Permission to use, copy, modify, and/or distribute this software"),
    ("BSD-3-Clause", "Neither the name"),
    ("Apache-2.0", "TERMS AND CONDITIONS FOR USE, REPRODUCTION, AND DISTRIBUTION"),
    ("Unicode-3.0", "UNICODE LICENSE V3"),
    ("CDLA-Permissive-2.0", "Community Data License Agreement"),
];

/// Positions in `ACCEPTED`.
type Licences = BTreeSet<usize>;

/// What to follow of an expression such as `(MIT OR Apache-2.0) AND Unicode-3.0`: all that is
/// joined with AND, and the best of what is joined with OR. `None` if that is not accepted.
fn choose(expression: &str) -> Option<Licences> {
    // Some older libraries write `MIT/Apache-2.0`.
    let spaced = expression.replace('/', " OR ").replace('(', " ( ").replace(')', " ) ");
    let mut words = spaced.split_whitespace().peekable();
    let chosen = either(&mut words);
    if words.next().is_some() { None } else { chosen }
}

type Words<'a> = std::iter::Peekable<std::str::SplitWhitespace<'a>>;

fn either(words: &mut Words) -> Option<Licences> {
    let mut best = all(words);
    while words.next_if_eq(&"OR").is_some() {
        let other = all(words);
        best = [best, other].into_iter().flatten().min_by_key(|one| one.last().copied());
    }
    best
}

fn all(words: &mut Words) -> Option<Licences> {
    let mut chosen = one(words);
    while words.next_if_eq(&"AND").is_some() {
        let other = one(words);
        chosen = chosen.zip(other).map(|(a, b)| &a | &b);
    }
    chosen
}

fn one(words: &mut Words) -> Option<Licences> {
    let word = words.next()?;
    if word == "(" {
        let inner = either(words);
        return inner.filter(|_| words.next() == Some(")"));
    }
    // An exception to a licence is not on the list, so neither is the licence with it.
    if words.next_if_eq(&"WITH").is_some() {
        words.next();
        return None;
    }
    let place = ACCEPTED.iter().position(|(name, _)| *name == word)?;
    Some(Licences::from([place]))
}

fn names(licences: &Licences) -> String {
    licences.iter().map(|at| ACCEPTED[*at].0).collect::<Vec<_>>().join(" AND ")
}

/// The licences whose text this is.
fn found_in(text: &str) -> Licences {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    (0..ACCEPTED.len()).filter(|at| text.contains(ACCEPTED[*at].1)).collect()
}

/// The same text for every way to end lines.
fn tidy(text: &str) -> String {
    let lines: Vec<_> = text.trim_start_matches('\u{feff}').lines().map(str::trim_end).collect();
    lines.join("\n").trim_matches('\n').to_owned()
}

/// A text from `server/licenses/`. It begins with lines such as `Crates: one, two` (or `Part:`
/// and a name), `Licence: MIT` and `From: https://…`. Behind an empty line comes the text.
struct Kept {
    /// What is in the program without being a crate. Empty if the text is for crates.
    part: String,
    /// The crates that contain no text themselves.
    crates: Vec<String>,
    licence: String,
    text: String,
}

fn kept(file: &str) -> Option<Kept> {
    let file = tidy(file);
    let (head, text) = file.split_once("\n\n")?;
    let head: BTreeMap<_, _> = head.lines().filter_map(|line| line.split_once(": ")).collect();
    let crates = head.get("Crates").map(|names| names.split(", ").map(str::to_owned).collect());
    Some(Kept {
        part: head.get("Part").copied().unwrap_or_default().to_owned(),
        crates: crates.unwrap_or_default(),
        licence: head.get("Licence")?.to_string(),
        text: format!("Text from {}\n\n{text}", head.get("From")?),
    })
}

struct Crate {
    name: String,
    version: String,
    licence: String,
    /// The name and content of the files at its top that are about licences.
    files: Vec<(String, String)>,
}

/// The texts of everything, each once with the names of all that it is for. Or what is wrong.
fn list(crates: &[Crate], kept: &[Kept]) -> Result<String, Vec<String>> {
    let mut texts = BTreeMap::<&str, BTreeSet<String>>::new();
    let mut wrong = Vec::new();
    for part in kept.iter().filter(|kept| !kept.part.is_empty()) {
        texts.entry(&part.text).or_default().insert(format!("{} ({})", part.part, part.licence));
    }
    for name in kept.iter().flat_map(|kept| &kept.crates) {
        if !crates.iter().any(|found| found.name == *name) {
            wrong.push(format!("{name}: is not used any more, remove it from server/licenses/"));
        }
    }
    for Crate { name, version, licence, files } in crates {
        let Some(chosen) = choose(licence) else {
            wrong.push(format!("{name} {version}: its licence is not accepted: {licence:?}"));
            continue;
        };
        let title = format!("{name} {version} ({})", names(&chosen));
        // Files with these names hold what has to stay with every copy, whatever the licence.
        let notice = |file: &str| file.starts_with("NOTICE") || file.starts_with("COPYRIGHT");
        let mut missing = chosen.clone();
        for (file, text) in files {
            let found = found_in(text);
            if notice(&file.to_uppercase()) || !chosen.is_disjoint(&found) {
                texts.entry(text).or_default().insert(title.clone());
            }
            missing = &missing - &found;
        }
        let by_hand = kept.iter().find(|kept| kept.crates.contains(name));
        match by_hand {
            None if missing.is_empty() => {}
            None => wrong.push(format!(
                "{name} {version}: contains no text of {}, add it to server/licenses/",
                names(&missing)
            )),
            Some(_) if missing.is_empty() => {
                wrong.push(format!("{name} {version}: has its own text, remove server/licenses/'s"))
            }
            Some(kept) if choose(&kept.licence).is_none_or(|kept| !missing.is_subset(&kept)) => {
                wrong.push(format!(
                    "{name} {version}: is now {}, but server/licenses/ has {}",
                    names(&chosen),
                    kept.licence
                ));
            }
            Some(kept) => {
                texts.entry(&kept.text).or_default().insert(title);
            }
        }
    }
    if !wrong.is_empty() {
        return Err(wrong);
    }
    let mut texts: Vec<_> = texts.into_iter().map(|(text, names)| (names, text)).collect();
    texts.sort();
    let (thick, thin) = ("=".repeat(80), "-".repeat(80));
    Ok(texts
        .into_iter()
        .map(|(names, text)| {
            let names = names.into_iter().collect::<Vec<_>>().join("\n");
            format!("{thick}\n{names}\n{thin}\n\n{text}\n\n")
        })
        .collect())
}

fn cargo(arguments: &[&str]) -> String {
    let targets = |flag| TARGETS.into_iter().flat_map(move |target| [flag, target]);
    let flag = if arguments[0] == "tree" { "--target" } else { "--filter-platform" };
    let output = Command::new(env!("CARGO"))
        .args(arguments)
        .arg("--locked")
        .args(targets(flag))
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap()
}

/// The crates whose code ends up in the program, so no macros and nothing for tests.
fn linked() -> Vec<Crate> {
    let tree = cargo(&["tree", "--edges=normal,no-proc-macro", "--prefix=none", "--format={p}"]);
    // `name v1.2.3`, and behind it a path or a mark for a repeated crate.
    let linked: BTreeSet<_> = tree
        .lines()
        .filter_map(|line| line.split_once(" v"))
        .map(|(name, rest)| (name, rest.split(' ').next().unwrap()))
        .collect();
    let all: serde_json::Value =
        serde_json::from_str(&cargo(&["metadata", "--format-version=1"])).unwrap();
    let text = |package: &serde_json::Value, key: &str| {
        package[key].as_str().unwrap_or_default().to_owned()
    };
    let crates: Vec<_> = all["packages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|package| Crate {
            name: text(package, "name"),
            version: text(package, "version"),
            licence: text(package, "license"),
            files: about_licences(Path::new(&text(package, "manifest_path")).parent().unwrap()),
        })
        .filter(|one| linked.contains(&(one.name.as_str(), one.version.as_str())))
        .filter(|one| one.name != env!("CARGO_PKG_NAME"))
        .collect();
    assert_eq!(crates.len() + 1, linked.len(), "cargo tree and cargo metadata differ");
    crates
}

fn about_licences(folder: &Path) -> Vec<(String, String)> {
    let mut files: Vec<_> = fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap())
        .filter(|entry| entry.file_type().unwrap().is_file())
        .map(|entry| entry.file_name().into_string().unwrap())
        .filter(|name| {
            let name = name.to_uppercase();
            ["LICENSE", "LICENCE", "COPYING", "COPYRIGHT", "NOTICE"]
                .iter()
                .any(|start| name.starts_with(start))
        })
        .collect();
    files.sort();
    files
        .into_iter()
        .map(|name| {
            let bytes = fs::read(folder.join(&name)).unwrap();
            (name, tidy(&String::from_utf8_lossy(&bytes)))
        })
        .collect()
}

#[test]
fn the_list_holds_the_licences_of_all_that_is_in_the_program() {
    let kept: Vec<_> = fs::read_dir("licenses")
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .map(|path| kept(&fs::read_to_string(&path).unwrap()).unwrap_or_else(|| panic!("{path:?}")))
        .collect();
    let list = list(&linked(), &kept).unwrap_or_else(|wrong| panic!("\n{}\n", wrong.join("\n")));
    if env::var_os("UPDATE_LICENSES").is_some() {
        fs::write(LIST, &list).unwrap();
    }
    let written = fs::read_to_string(LIST).unwrap_or_default();
    assert!(
        tidy(&written) == tidy(&list),
        "\nThe libraries have changed, and web/licenses-server.txt has not. This rewrites it:\n\
         \n    {REWRITE}\n"
    );
}

#[test]
fn a_choice_of_licences_is_made() {
    for (expression, chosen) in [
        ("MIT", "MIT"),
        ("Apache-2.0 OR MIT", "MIT"),
        ("MIT/Apache-2.0", "MIT"),
        ("Unlicense OR MIT", "MIT"),
        ("GPL-2.0-only OR ISC", "ISC"),
        ("Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT", "MIT"),
        ("Apache-2.0 OR BSL-1.0", "BSL-1.0"),
        ("MIT AND BSD-3-Clause", "MIT AND BSD-3-Clause"),
        ("(MIT OR Apache-2.0) AND Unicode-3.0", "MIT AND Unicode-3.0"),
        // AND binds more closely than OR.
        ("Apache-2.0 OR MIT AND Unicode-3.0", "Apache-2.0"),
        ("ISC AND (Apache-2.0 OR ISC OR MIT-0) AND Apache-2.0", "MIT-0 AND ISC AND Apache-2.0"),
    ] {
        assert_eq!(names(&choose(expression).expect(expression)), chosen, "{expression}");
    }
    for refused in [
        "",
        "GPL-3.0-only",
        "MPL-2.0",
        "MIT AND GPL-2.0-only",
        "(MIT OR ISC) AND LGPL-2.1-or-later",
        "GPL-2.0-only OR AGPL-3.0-only",
        "Apache-2.0 WITH LLVM-exception",
        "MIT ISC",
        "(MIT",
        "MIT OR ISC)",
    ] {
        assert_eq!(choose(refused), None, "{refused}");
    }
}

const MIT: &str = "Copyright (c) A\n\nThe above copyright notice and this permission\nnotice";
const APACHE: &str = "TERMS AND CONDITIONS FOR USE, REPRODUCTION, AND DISTRIBUTION";

fn library(name: &str, licence: &str, files: &[(&str, &str)]) -> Crate {
    let files = files.iter().map(|(name, text)| (name.to_string(), tidy(text))).collect();
    Crate { name: name.into(), version: "1.0.0".into(), licence: licence.into(), files }
}

#[test]
fn a_text_is_listed_once_with_all_it_is_for() {
    let crates = [
        library("b", "MIT", &[("license.md", &MIT.replace('\n', "\r\n"))]),
        library("a", "MIT OR Apache-2.0", &[("LICENSE-APACHE", APACHE), ("LICENSE-MIT", MIT)]),
        library("c", "Apache-2.0", &[("LICENSE", APACHE), ("Notice.txt", "Made by C")]),
    ];
    let part = kept("Part: Runtime\nLicence: ISC\nFrom: a.example\n\nThe text\n\nof it").unwrap();
    let list = list(&crates, &[part]).unwrap();
    let blocks: Vec<_> = list.split(&"=".repeat(80)).skip(1).map(str::trim).collect();
    let line = "-".repeat(80);
    assert_eq!(
        blocks,
        [
            format!("Runtime (ISC)\n{line}\n\nText from a.example\n\nThe text\n\nof it"),
            format!("a 1.0.0 (MIT)\nb 1.0.0 (MIT)\n{line}\n\n{MIT}"),
            format!("c 1.0.0 (Apache-2.0)\n{line}\n\nMade by C"),
            format!("c 1.0.0 (Apache-2.0)\n{line}\n\n{APACHE}"),
        ]
    );
}

#[test]
fn what_is_missing_or_not_accepted_is_named() {
    let by_hand = |crates: &str, licence: &str| {
        kept(&format!("Crates: {crates}\nLicence: {licence}\nFrom: a.example\n\ntext")).unwrap()
    };
    let wrong = |one: Crate, kept: &[Kept]| list(&[one], kept).unwrap_err();
    assert_eq!(
        wrong(library("viral", "GPL-3.0-only", &[("LICENSE", MIT)]), &[]),
        ["viral 1.0.0: its licence is not accepted: \"GPL-3.0-only\""]
    );
    assert_eq!(
        wrong(library("bare", "MIT AND Apache-2.0", &[("LICENSE", MIT)]), &[]),
        ["bare 1.0.0: contains no text of Apache-2.0, add it to server/licenses/"]
    );
    assert!(list(&[library("bare", "MIT", &[])], &[by_hand("bare", "MIT")]).is_ok());
    assert_eq!(
        wrong(library("bare", "ISC", &[]), &[by_hand("bare", "MIT")]),
        ["bare 1.0.0: is now ISC, but server/licenses/ has MIT"]
    );
    assert_eq!(
        wrong(library("full", "MIT", &[("LICENSE", MIT)]), &[by_hand("full, gone", "MIT")]),
        [
            "gone: is not used any more, remove it from server/licenses/",
            "full 1.0.0: has its own text, remove server/licenses/'s",
        ]
    );
}
