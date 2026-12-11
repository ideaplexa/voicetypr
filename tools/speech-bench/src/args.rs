//! `--key value` arguments. Unknown, repeated or unused keys are errors.

use crate::failure::{Result, ARGUMENTS};
use std::{collections::BTreeMap, ffi::OsString, path::PathBuf, str::FromStr};

#[derive(Debug, Default)]
pub struct Args {
    values: BTreeMap<String, OsString>,
}

impl Args {
    pub fn parse(items: impl IntoIterator<Item = OsString>) -> Result<Self> {
        let mut values = BTreeMap::new();
        let mut items = items.into_iter();
        while let Some(key) = items.next() {
            let key = key.into_string().map_err(|_| ARGUMENTS)?;
            let key = key.strip_prefix("--").ok_or(ARGUMENTS)?;
            if key.is_empty()
                || !key
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            {
                return Err(ARGUMENTS);
            }
            let value = items.next().ok_or(ARGUMENTS)?;
            if values.insert(key.to_owned(), value).is_some() {
                return Err(ARGUMENTS);
            }
        }
        Ok(Self { values })
    }

    /// Moves every key starting with `prefix` into a new set.
    pub fn split_prefix(&mut self, prefix: &str) -> Self {
        let keys: Vec<String> = self
            .values
            .keys()
            .filter(|k| k.starts_with(prefix))
            .cloned()
            .collect();
        let values = keys
            .into_iter()
            .filter_map(|k| self.values.remove(&k).map(|v| (k, v)))
            .collect();
        Self { values }
    }

    pub fn path(&mut self, key: &str) -> Result<PathBuf> {
        self.opt_path(key)?.ok_or(ARGUMENTS)
    }

    pub fn opt_path(&mut self, key: &str) -> Result<Option<PathBuf>> {
        match self.values.remove(key) {
            Some(v) if v.is_empty() => Err(ARGUMENTS),
            Some(v) => Ok(Some(PathBuf::from(v))),
            None => Ok(None),
        }
    }

    pub fn text(&mut self, key: &str) -> Result<String> {
        self.opt_text(key)?.ok_or(ARGUMENTS)
    }

    pub fn opt_text(&mut self, key: &str) -> Result<Option<String>> {
        self.values
            .remove(key)
            .map(|v| v.into_string().map_err(|_| ARGUMENTS))
            .transpose()
    }

    pub fn choice(
        &mut self,
        key: &str,
        allowed: &[&'static str],
        default: &'static str,
    ) -> Result<&'static str> {
        match self.opt_text(key)? {
            None => Ok(default),
            Some(v) => allowed.iter().copied().find(|a| *a == v).ok_or(ARGUMENTS),
        }
    }

    pub fn number<T: FromStr>(&mut self, key: &str, default: Option<T>) -> Result<T> {
        match self.opt_text(key)? {
            Some(v) => v.parse().map_err(|_| ARGUMENTS),
            None => default.ok_or(ARGUMENTS),
        }
    }

    pub fn sha256(&mut self, key: &str) -> Result<String> {
        let v = self.text(key)?;
        if v.len() == 64
            && v.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            Ok(v)
        } else {
            Err(ARGUMENTS)
        }
    }

    pub fn finish(self) -> Result<()> {
        if self.values.is_empty() {
            Ok(())
        } else {
            Err(ARGUMENTS)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(items: &[&str]) -> Result<Args> {
        Args::parse(items.iter().map(OsString::from))
    }

    #[test]
    fn rejects_repeats_positionals_and_leftovers() {
        assert!(parse(&["--a", "1", "--a", "2"]).is_err());
        assert!(parse(&["a", "1"]).is_err());
        assert!(parse(&["--a"]).is_err());
        let mut args = parse(&["--a", "1", "--b", "2"]).unwrap();
        assert_eq!(args.number::<u32>("a", None), Ok(1));
        assert!(args.finish().is_err());
    }

    #[test]
    fn prefix_split_and_choices() {
        let mut args = parse(&["--own-math", "reference", "--threads", "4"]).unwrap();
        let mut own = args.split_prefix("own-");
        assert_eq!(
            own.choice("own-math", &["reference", "fast"], "reference"),
            Ok("reference")
        );
        assert!(own.finish().is_ok());
        assert_eq!(args.number::<u32>("threads", None), Ok(4));
        assert_eq!(args.choice("x", &["a"], "a"), Ok("a"));
        assert!(args.finish().is_ok());
    }
}
