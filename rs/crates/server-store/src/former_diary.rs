//! The places that were once an account's Diary folder (noevia#4540). Choosing another folder moves nothing, so what was
//! written there stays as private as the Diary until the person says otherwise.
//!
//! A place is the storage address with the folder below it. What it means for the address in use now is worked out here
//! alone, when the connection is saved ([`Former::shut`]); every reader, the Node process too, only reads the outcome.
//! Whatever can't be worked out closes the storage: `""` in `shut` is everything in it.

use serde_json::{json, Value};

/// One such place.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Former {
    /// Names it to the page; tells nothing.
    pub id: String,
    /// The storage address it lay below, without a user name or password in it.
    pub base: String,
    /// The folder as it was saved, slashes around it aside. Empty: the Diary was at the top of the storage.
    pub folder: String,
    /// The folders below the present address that stay closed for it. `""`: everything there.
    pub shut: Vec<String>,
}

impl Former {
    /// Whether nothing in the present storage can be read while this place is private.
    pub fn shuts_all(&self) -> bool {
        self.shut.iter().any(String::is_empty)
    }
}

pub(crate) fn read(text: &str) -> Option<Vec<Former>> {
    let Value::Array(items) = serde_json::from_str(text).ok()? else {
        return None;
    };
    items
        .iter()
        .map(|item| {
            let field = |key: &str| Some(item.get(key)?.as_str()?.to_owned());
            Some(Former {
                id: field("id")?,
                base: field("base")?,
                folder: field("folder")?,
                shut: item
                    .get("shut")?
                    .as_array()?
                    .iter()
                    .map(|s| s.as_str().map(str::to_owned))
                    .collect::<Option<_>>()?,
            })
        })
        .collect()
}

pub(crate) fn write(list: &[Former]) -> String {
    Value::Array(
        list.iter()
            .map(|f| json!({"id": f.id, "base": f.base, "folder": f.folder, "shut": f.shut}))
            .collect(),
    )
    .to_string()
}

/// Notes that the Diary leaves `folder` below `base` for `next`, when it does.
pub(crate) fn leave(list: &mut Vec<Former>, id: String, left: (&str, &str), next: (&str, &str)) {
    let place = |(base, folder): (&str, &str)| (address(base), folder.trim_matches('/').to_owned());
    let (left, next) = (place(left), place(next));
    if left != next
        && !list
            .iter()
            .any(|f| (&f.base, &f.folder) == (&left.0, &left.1))
    {
        list.push(Former {
            id,
            base: left.0,
            folder: left.1,
            shut: Vec::new(),
        });
    }
}

/// Works out for every place what it closes below the address `base`.
pub(crate) fn settle(list: &mut [Former], base: &str) {
    for f in list {
        f.shut = shut(base, &f.base, &f.folder);
    }
}

/// The address as places are compared: no login in it, no slash at its end.
fn address(base: &str) -> String {
    let base = base.trim().trim_end_matches('/');
    let Some((scheme, rest)) = base.split_once("://") else {
        return base.to_owned();
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (host, path) = rest.split_at(end);
    let host = host.rsplit_once('@').map_or(host, |(_, h)| h);
    format!("{scheme}://{host}{path}")
}

/// The `scheme://host:port` of an address, host lowercased, no path or login. Two addresses with
/// the same authority are the same endpoint; a different port or scheme is a different one — even
/// where [`tree`]'s port-fuzzy host treats them as the same host (one NAS reached two ways).
fn authority(base: &str) -> String {
    let a = address(base);
    let (scheme, rest) = a.split_once("://").map_or(("", a.as_str()), |(s, r)| (s, r));
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    format!("{scheme}://{}", host.to_lowercase())
}

/// Where an address leads.
struct Tree {
    host: String,
    /// The person's own files, by a path that servers are known to use for them; `path` starts there.
    /// The same files can have several such addresses.
    known: bool,
    path: Vec<String>,
}

fn tree(base: &str) -> Tree {
    let base = address(base);
    let rest = base.split_once("://").map_or(base.as_str(), |(_, r)| r);
    let rest = rest.split(['?', '#']).next().unwrap_or("");
    let mut parts = rest.split('/');
    let host = parts.next().unwrap_or("");
    let host = host
        .rsplit_once(':')
        .filter(|(_, port)| port.bytes().all(|b| b.is_ascii_digit()))
        .map_or(host, |(h, _)| h)
        .to_lowercase();
    let path: Vec<String> = parts.filter(|p| !p.is_empty()).map(decoded).collect();
    let is = |at: usize, name: &str| path.get(at).is_some_and(|p| p.eq_ignore_ascii_case(name));
    let own = (0..path.len()).find_map(|at| {
        let at = if is(at, "remote.php") { at + 1 } else { at };
        if is(at, "webdav") {
            return Some(at + 1);
        }
        (is(at, "dav") && (is(at + 1, "files") || is(at + 1, "spaces")) && path.len() > at + 2)
            .then_some(at + 3)
    });
    Tree {
        host,
        known: own.is_some(),
        path: path.get(own.unwrap_or(0)..).unwrap_or(&[]).to_vec(),
    }
}

fn decoded(part: &str) -> String {
    let bytes = part.as_bytes();
    let hex = |at: usize| {
        let pair = bytes.get(at..at + 2)?;
        u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()
    };
    let (mut out, mut at) = (Vec::with_capacity(bytes.len()), 0);
    while let Some(&b) = bytes.get(at) {
        match (b, hex(at + 1)) {
            (b'%', Some(value)) => {
                out.push(value);
                at += 3;
            }
            _ => {
                out.push(b);
                at += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// What the place `folder` below `then` closes below `now`.
fn shut(now: &str, then: &str, folder: &str) -> Vec<String> {
    let everything = vec![String::new()];
    let named = storage_path::safe_relative_path(folder).unwrap_or_default();
    // The top of the storage, or a name that no path is sure to be compared with.
    if named.is_empty() || storage_path::space_at_an_edge(folder) {
        return everything;
    }
    if address(now) == address(then) {
        return vec![named];
    }
    // The drop-the-old-name shortcut below is safe only on a proven-identical endpoint: a mere
    // port or scheme change (`tree` strips the port, so `same_host` can't see it) is a different
    // server where the former folder may still live under its old name, and must be kept (#4584).
    let same_endpoint = authority(now) == authority(then);
    let (now, then) = (tree(now), tree(then));
    let same_host = now.host == then.host;
    if now.known != then.known {
        return if same_host { everything } else { vec![named] };
    }
    let mut place = then.path;
    place.extend(named.split('/').map(str::to_owned));
    let within = |inner: &[String], outer: &[String]| {
        inner.len() >= outer.len()
            && outer
                .iter()
                .zip(inner)
                .all(|(a, b)| a.to_lowercase() == b.to_lowercase())
    };
    if within(&now.path, &place) {
        return everything;
    }
    if within(&place, &now.path) {
        let below = place.get(now.path.len()..).unwrap_or(&[]).join("/");
        // Another server (or the same host on a different port/scheme): the files may still be
        // there under the old name, so keep it. Drop it only on a proven-identical endpoint.
        return if same_endpoint || below == named {
            vec![below]
        } else {
            vec![below, named]
        };
    }
    if same_host && !now.known {
        return everything;
    }
    vec![named]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_place_is_found_again_below_another_address() {
        const NC: &str = "https://cloud.example/remote.php/dav/files/alice";
        for (now, then, folder, want) in [
            (NC, NC, "Notes/Diary", &["Notes/Diary"][..]),
            (&format!("{NC}/"), NC, "Notes/Diary", &["Notes/Diary"]),
            // One folder further down, and up, on the same server.
            (&format!("{NC}/Notes"), NC, "Notes/Diary", &["Diary"]),
            (&format!("{NC}/notes"), NC, "Notes/Diary", &["Diary"]),
            (NC, &format!("{NC}/Notes"), "Diary", &["Notes/Diary"]),
            (
                NC,
                &format!("{NC}/My%20notes"),
                "Diary",
                &["My notes/Diary"],
            ),
            // The address is in the old Diary folder, or is it.
            (&format!("{NC}/Notes/Diary/2031"), NC, "Notes/Diary", &[""]),
            (&format!("{NC}/Notes/Diary"), NC, "Notes/Diary", &[""]),
            // Beside it: kept by name.
            (&format!("{NC}/Work"), NC, "Notes/Diary", &["Notes/Diary"]),
            // Other addresses of the same files.
            (
                "https://cloud.example/remote.php/webdav/Notes",
                NC,
                "Notes/Diary",
                &["Diary"],
            ),
            (
                "https://cloud.example/dav/spaces/a$b",
                &format!("{NC}/Notes"),
                "Diary",
                &["Notes/Diary"],
            ),
            // Another server, by both names the files may have there.
            (
                "https://new.example/dav/spaces/a",
                &format!("{NC}/Notes"),
                "Diary",
                &["Notes/Diary", "Diary"],
            ),
            (
                "https://new.example/dav",
                NC,
                "Notes/Diary",
                &["Notes/Diary"],
            ),
            // One server, and nothing says how the two addresses belong together.
            ("https://cloud.example/files", NC, "Notes/Diary", &[""]),
            (
                "https://nas.example:8443/b",
                "http://nas.example/a",
                "Diary",
                &[""],
            ),
            (
                "https://nas.example/a/Diary",
                "https://nas.example/a",
                "Diary",
                &[""],
            ),
            (
                "https://nas.example/a",
                "https://nas.example/a/b",
                "Diary",
                &["b/Diary"],
            ),
            // A port (or scheme) change is a different endpoint: the former folder is kept under
            // its old name, not dropped by the port-fuzzy same-host shortcut (#4584 follow-up 1).
            (
                "https://nas.example:8443/a",
                "https://nas.example/a/Notes",
                "Diary",
                &["Notes/Diary", "Diary"],
            ),
            (
                "https://nas.example/a/Notes",
                "https://nas.example:8443/a",
                "Diary",
                &[""],
            ),
            // The top of the storage, and names that are none.
            (NC, NC, "", &[""]),
            (NC, NC, "../x", &[""]),
            (NC, NC, "Diary ", &[""]),
            (NC, NC, "Notes /Diary", &[""]),
        ] {
            assert_eq!(shut(now, then, folder), want, "{now} {then} {folder:?}");
        }
    }

    #[test]
    fn a_place_is_noted_once_and_without_a_login() {
        let mut list = Vec::new();
        let mut leave = |left, next| {
            let id = list.len().to_string();
            super::leave(&mut list, id, left, next);
        };
        const A: &str = "https://ada:pw@nas.example/dav/";
        leave((A, "/Diary/"), ("https://nas.example/dav", "Diary"));
        leave((A, "Diary"), (A, "New"));
        leave((A, "Diary"), (A, "New"));
        leave((A, "Diary"), ("https://nas.example/dav/sub", "Diary"));
        leave((A, ""), (A, "New"));
        let places: Vec<_> = list
            .iter()
            .map(|f| (f.base.as_str(), f.folder.as_str()))
            .collect();
        assert_eq!(
            places,
            [
                ("https://nas.example/dav", "Diary"),
                ("https://nas.example/dav", "")
            ]
        );
        settle(&mut list, "https://nas.example/dav");
        assert_eq!(read(&write(&list)), Some(list.clone()));
        let all: Vec<bool> = list.iter().map(Former::shuts_all).collect();
        assert_eq!(all, [false, true]);
        for bad in [
            "",
            "{}",
            "[1]",
            r#"["Old"]"#,
            r#"[{"id":"1","base":"","folder":"a"}]"#,
        ] {
            assert_eq!(read(bad), None, "{bad}");
        }
    }
}
