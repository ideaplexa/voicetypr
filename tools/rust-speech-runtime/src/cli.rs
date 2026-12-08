pub fn threads(args: &[String]) -> Result<i32, &'static str> {
    if ![6, 8].contains(&args.len())
        || !["cpu", "metal"].contains(&args[1].as_str())
        || !["rust", "native"].contains(&args[2].as_str())
    {
        return Err("ARGUMENTS");
    }
    if args.len() == 6 {
        return Ok(3);
    }
    if args[6] != "--threads" {
        return Err("ARGUMENTS");
    }
    args[7]
        .parse::<i32>()
        .ok()
        .filter(|value| (1..=64).contains(value))
        .ok_or("THREADS_RANGE")
}

#[cfg(test)]
mod tests {
    use super::threads;

    fn arguments(tail: &[&str]) -> Vec<String> {
        ["spike", "cpu", "rust", "model", "manifest", "output"]
            .into_iter()
            .chain(tail.iter().copied())
            .map(str::to_owned)
            .collect()
    }

    #[test]
    fn default_and_requested_profiles() {
        assert_eq!(threads(&arguments(&[])), Ok(3));
        for count in [1, 3, 8, 64] {
            assert_eq!(
                threads(&arguments(&["--threads", &count.to_string()])),
                Ok(count)
            );
        }
    }

    #[test]
    fn rejects_invalid_or_ambiguous_invocations() {
        for count in ["0", "-1", "65", "999999999999", "3.5", "many"] {
            assert_eq!(
                threads(&arguments(&["--threads", count])),
                Err("THREADS_RANGE")
            );
        }
        for tail in [
            vec!["--threads"],
            vec!["--thread", "8"],
            vec!["--threads", "3", "--threads", "8"],
        ] {
            assert_eq!(threads(&arguments(&tail)), Err("ARGUMENTS"));
        }
        for length in 0..6 {
            assert_eq!(threads(&arguments(&[])[..length]), Err("ARGUMENTS"));
        }
    }
}
