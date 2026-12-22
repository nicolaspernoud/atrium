use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use http::StatusCode;
use rand::{RngExt, distr::Alphanumeric, rng};
use serde::{Deserialize, de};
use trim_in_place::TrimInPlace;

pub fn random_string(size: usize) -> String {
    rng()
        .sample_iter(&Alphanumeric)
        .take(size)
        .map(char::from)
        .collect()
}

pub fn string_trim<'de, D>(d: D) -> Result<String, D::Error>
where
    D: de::Deserializer<'de>,
{
    let mut de_string = String::deserialize(d)?;
    de_string.trim_in_place();
    Ok(de_string)
}

pub fn option_string_trim<'de, D>(d: D) -> Result<Option<String>, D::Error>
where
    D: de::Deserializer<'de>,
{
    let mut de_string: Option<String> = Option::deserialize(d)?;
    if let Some(ref mut de_string) = de_string
        && de_string.trim_in_place().is_empty()
    {
        return Ok(None);
    }
    Ok(de_string)
}

fn trim_and_filter_vec(vec: Vec<String>) -> Vec<String> {
    vec.into_iter()
        .map(|mut s| {
            s.trim_in_place();
            s
        })
        .filter(|s| !s.is_empty())
        .collect()
}

pub fn vec_trim_remove_empties<'de, D>(d: D) -> Result<Vec<String>, D::Error>
where
    D: de::Deserializer<'de>,
{
    Ok(trim_and_filter_vec(Vec::<String>::deserialize(d)?))
}

pub fn option_vec_trim_remove_empties<'de, D>(d: D) -> Result<Option<Vec<String>>, D::Error>
where
    D: de::Deserializer<'de>,
{
    Ok(Option::<Vec<String>>::deserialize(d)?.map(trim_and_filter_vec))
}

pub(crate) fn is_default<T: Default + PartialEq>(t: &T) -> bool {
    t == &T::default()
}

const QUERY_ERROR: (StatusCode, &str) = (StatusCode::BAD_REQUEST, "query is empty");

pub fn query_pairs_or_error(
    query: Option<&str>,
) -> Result<HashMap<String, String>, (StatusCode, &'static str)> {
    let query = query.ok_or(QUERY_ERROR)?;
    if query.is_empty() {
        return Err(QUERY_ERROR);
    }
    Ok(extract_query_pairs(query))
}

pub fn extract_query_pairs(query: &str) -> HashMap<String, String> {
    let mut pairs = HashMap::new();
    for keyvalue in query.split('&') {
        let (key, value) = keyvalue.split_once('=').unwrap_or((keyvalue, ""));
        let key = urlencoding::decode(key).map_or_else(|_| key.to_string(), |s| s.into_owned());
        let value =
            urlencoding::decode(value).map_or_else(|_| value.to_string(), |s| s.into_owned());
        pairs.insert(key, value);
    }
    pairs
}

pub fn select_entries_by_value(
    hashmap: &HashMap<String, String>,
    values_to_select: Vec<&str>,
) -> Vec<String> {
    let values_set: HashSet<&str> = values_to_select.into_iter().collect();
    hashmap
        .iter()
        .filter(|(_, value)| values_set.contains(value.as_str()))
        .map(|(key, _)| key.clone())
        .collect()
}

// Source - https://stackoverflow.com/a/78500639
// Posted by Arri, modified by community. See post 'Timeline' for change history
// Retrieved 2026-03-21, License - CC BY-SA 4.0

fn normalize_path(path: &Path) -> Option<PathBuf> {
    let mut test_path = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::ParentDir => {
                if !test_path.pop() {
                    return None;
                }
            }
            std::path::Component::CurDir => {}
            _ => test_path.push(component.as_os_str()),
        }
    }
    Some(test_path)
}

fn resolve_path(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| {
        if path.is_absolute() {
            path.to_path_buf()
        } else {
            std::env::current_dir().map_or_else(|_| path.to_path_buf(), |d| d.join(path))
        }
    })
}

pub fn is_path_within_base(path: &Path, base: &Path) -> bool {
    let path_buf = resolve_path(path);
    let base_buf = resolve_path(base);
    match (normalize_path(&path_buf), normalize_path(&base_buf)) {
        (Some(norm_path), Some(norm_base)) => norm_path.starts_with(norm_base),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    #[test]
    fn test_string_trim() {
        #[derive(Deserialize)]
        struct Foo {
            #[serde(deserialize_with = "string_trim")]
            name: String,
        }
        let json = r#"{"name":" "}"#;
        let foo = serde_json::from_str::<Foo>(json).unwrap();
        assert_eq!(foo.name, "");
    }

    #[test]
    fn test_option_string_trim() {
        #[derive(Deserialize)]
        struct OptionFoo {
            #[serde(deserialize_with = "option_string_trim")]
            name: Option<String>,
        }
        let json = r#"{"name":" "}"#;
        let foo = serde_json::from_str::<OptionFoo>(json).unwrap();
        assert_eq!(foo.name, None);

        #[derive(Deserialize)]
        struct OptionBar {
            #[serde(default, deserialize_with = "option_string_trim")]
            name: Option<String>,
            addr: String,
        }
        let json = r#"{"addr":"ABC"}"#;
        let foo = serde_json::from_str::<OptionBar>(json).unwrap();
        assert_eq!(foo.name, None);
        assert_eq!(foo.addr, "ABC");
    }

    #[test]
    fn test_vec_trim_remove_empties() {
        #[derive(Deserialize)]
        struct Foo {
            #[serde(deserialize_with = "vec_trim_remove_empties")]
            names: Vec<String>,
        }
        let json = r#"{"names":["to_keep","  to_trim  ","","     "]}"#;
        let foo = serde_json::from_str::<Foo>(json).unwrap();
        assert!(foo.names.len() == 2);
        assert_eq!(foo.names[0], "to_keep");
        assert_eq!(foo.names[1], "to_trim");
    }

    #[test]
    fn test_option_vec_trim_remove_empties() {
        #[derive(Deserialize)]
        struct Foo {
            #[serde(default, deserialize_with = "option_vec_trim_remove_empties")]
            names: Option<Vec<String>>,
        }
        let json = r#"{"names":["to_keep","  to_trim  ","","     "]}"#;
        let foo = serde_json::from_str::<Foo>(json).unwrap();
        let names = foo.names.unwrap();
        assert!(names.len() == 2);
        assert_eq!(names[0], "to_keep");
        assert_eq!(names[1], "to_trim");
        let json = r#"{}"#;
        let foo = serde_json::from_str::<Foo>(json).unwrap();
        assert!(foo.names.is_none());
    }

    #[test]
    fn test_query_pairs_ok() {
        let query = Some("a=1&b=2&c=3&d=%2e%2e%2f");
        let qp = query_pairs_or_error(query).unwrap();
        assert_eq!(qp.get("a").unwrap(), "1");
        assert_eq!(qp.get("c").unwrap(), "3");
        assert_eq!(qp.get("d").unwrap(), "../");
    }

    #[test]
    fn test_query_pairs_none() {
        let query = None;
        let qp = query_pairs_or_error(query);
        assert!(qp.is_err());
    }

    #[test]
    fn test_query_pairs_empty() {
        let query = Some("");
        let qp = query_pairs_or_error(query);
        assert!(qp.is_err());
    }

    #[test]
    fn test_query_pairs_empty_value() {
        let query = Some("a=1&b=2&c=");
        let qp = query_pairs_or_error(query).unwrap();
        assert_eq!(qp.get("a").unwrap(), "1");
        assert!(qp.get("c").unwrap().is_empty());
    }

    #[test]
    fn test_select_entries_by_value() {
        // Test with non-empty hashmap and non-empty values_to_select
        let hashmap = HashMap::from([
            ("key1".to_owned(), "value1".to_owned()),
            ("key2".to_owned(), "value2".to_owned()),
            ("key3".to_owned(), "value3".to_owned()),
            ("key4".to_owned(), "value4".to_owned()),
        ]);

        // Nominal case
        let values_to_select = vec!["value2", "value4"];
        let mut selected_keys = select_entries_by_value(&hashmap, values_to_select);
        selected_keys.sort();
        assert_eq!(selected_keys, vec!["key2", "key4"]);

        // Test with values unexisting in hashmap
        let values_to_select = vec!["value5", "value6"];
        let selected_keys = select_entries_by_value(&hashmap, values_to_select);
        assert_eq!(selected_keys, Vec::<String>::new());

        // Test with empty hashmap
        let empty_hashmap: HashMap<String, String> = HashMap::new();
        let values_to_select = vec!["value1", "value2"];
        let selected_keys = select_entries_by_value(&empty_hashmap, values_to_select);
        assert_eq!(selected_keys, Vec::<String>::new());

        // Test with empty values_to_select
        let values_to_select = Vec::<&str>::new();
        let selected_keys = select_entries_by_value(&hashmap, values_to_select);
        assert_eq!(selected_keys, Vec::<String>::new());

        // Test with both empty hashmap and empty values_to_select
        let values_to_select = Vec::<&str>::new();
        let selected_keys = select_entries_by_value(&empty_hashmap, values_to_select);
        assert_eq!(selected_keys, Vec::<String>::new());
    }

    #[test]
    fn normalize_path_test() {
        assert_eq!(normalize_path(Path::new(".")), Some(PathBuf::from("")));
        assert_eq!(normalize_path(Path::new("a")), Some(PathBuf::from("a")));
        assert_eq!(
            normalize_path(Path::new("./././a/..")),
            Some(PathBuf::from(""))
        );
        assert_eq!(normalize_path(Path::new("a/..")), Some(PathBuf::from("")));
        assert_eq!(
            normalize_path(Path::new("a/../b")),
            Some(PathBuf::from("b"))
        );
        assert_eq!(normalize_path(Path::new("..")), None);
        assert_eq!(normalize_path(Path::new("a/../..")), None);
    }

    #[test]
    fn is_path_within_base_test() {
        assert!(is_path_within_base(Path::new("a/b/c"), Path::new("a")));
        assert!(is_path_within_base(Path::new("a/b/c"), Path::new("a/b")));
        assert!(is_path_within_base(Path::new("a/b/c"), Path::new("a/b/c")));
        assert!(is_path_within_base(Path::new(""), Path::new("")));
        assert!(is_path_within_base(Path::new("a/."), Path::new("a/")));
        assert!(!is_path_within_base(
            Path::new("a/b/c"),
            Path::new("a/b/c/d")
        ));
        assert!(!is_path_within_base(Path::new(""), Path::new("a/b/c/d")));
        assert!(!is_path_within_base(Path::new("a/.."), Path::new("a/")));
    }
}
