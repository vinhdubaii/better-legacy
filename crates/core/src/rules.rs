//! Decides which rule-guarded entries apply. Used for libraries, and for
//! arguments from Phase 4 on.

use std::collections::BTreeSet;

use regex_lite::Regex;

use crate::version::{OsRule, Rule, RuleAction, VersionRange};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    Windows,
    Linux,
    MacOs,
}

impl Os {
    /// The name Mojang uses in rules and in `natives`.
    pub fn name(self) -> &'static str {
        match self {
            Self::Windows => "windows",
            Self::Linux => "linux",
            Self::MacOs => "osx",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arch {
    X86,
    X86_64,
    Arm64,
}

impl Arch {
    /// The value of `${arch}` in the name of a native classifier.
    pub fn bits(self) -> &'static str {
        match self {
            Self::X86 => "32",
            Self::X86_64 | Self::Arm64 => "64",
        }
    }

    fn is_named(self, name: &str) -> bool {
        matches!(
            (self, name),
            (Self::X86, "x86") | (Self::X86_64, "x86_64") | (Self::Arm64, "arm64")
        )
    }
}

/// The machine that files are chosen for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Platform {
    pub os: Os,
    pub arch: Arch,
    /// Dot separated, such as "10.0.19045".
    pub os_version: String,
}

impl Platform {
    /// The Windows machine this program runs on.
    #[cfg(windows)]
    pub fn target() -> Self {
        let version = windows_version::OsVersion::current();
        let arch = if cfg!(target_arch = "x86") {
            Arch::X86
        } else if cfg!(target_arch = "aarch64") {
            Arch::Arm64
        } else {
            Arch::X86_64
        };
        Self {
            os: Os::Windows,
            arch,
            os_version: format!("{}.{}.{}", version.major, version.minor, version.build),
        }
    }

    /// Only Windows is supported, so other hosts stand in for a Windows 10
    /// x86_64 machine. This is for development.
    #[cfg(not(windows))]
    pub fn target() -> Self {
        Self {
            os: Os::Windows,
            arch: Arch::X86_64,
            os_version: "10.0.19045".to_owned(),
        }
    }
}

/// Whether an entry guarded by `rules` is used.
///
/// Without rules it is. Otherwise it starts excluded, and the last rule that
/// matches decides. `features` lists the features the caller has enabled.
pub fn allows(rules: &[Rule], platform: &Platform, features: &BTreeSet<&str>) -> bool {
    if rules.is_empty() {
        return true;
    }
    rules
        .iter()
        .rev()
        .find(|rule| matches(rule, platform, features))
        .is_some_and(|rule| rule.action == RuleAction::Allow)
}

fn matches(rule: &Rule, platform: &Platform, features: &BTreeSet<&str>) -> bool {
    rule.action != RuleAction::Unknown
        && rule.os.as_ref().is_none_or(|os| os_matches(os, platform))
        && rule
            .features
            .iter()
            .flatten()
            .all(|(name, wanted)| wanted.as_bool() == Some(features.contains(name.as_str())))
}

fn os_matches(rule: &OsRule, platform: &Platform) -> bool {
    let name = rule.name.as_deref();
    let arch = rule.arch.as_deref();
    let pattern = rule.version.as_deref();
    let range = rule.version_range.as_ref();

    name.is_none_or(|name| name == platform.os.name())
        && arch.is_none_or(|arch| platform.arch.is_named(arch))
        // `version` is a regular expression, such as "^10\\.".
        && pattern.is_none_or(|pattern| {
            Regex::new(pattern).is_ok_and(|regex| regex.is_match(&platform.os_version))
        })
        && range.is_none_or(|range| in_range(&platform.os_version, range))
}

/// `min` is inclusive and `max` is exclusive.
///
/// Mojang does not document this. Version 26.4.1 uses the same number as the
/// `min` of one JVM flag set and the `max` of the other, and the two sets must
/// not both apply, so exactly one bound can be inclusive.
fn in_range(version: &str, range: &VersionRange) -> bool {
    let Some(version) = numbers(version) else {
        return false;
    };
    let min_holds = range
        .min
        .as_deref()
        .is_none_or(|min| numbers(min).is_some_and(|min| version >= min));
    let max_holds = range
        .max
        .as_deref()
        .is_none_or(|max| numbers(max).is_some_and(|max| version < max));
    min_holds && max_holds
}

/// Up to four dot separated numbers. Missing ones are zero.
fn numbers(version: &str) -> Option<[u64; 4]> {
    let mut numbers = [0; 4];
    for (index, part) in version.split('.').enumerate() {
        *numbers.get_mut(index)? = part.parse().ok()?;
    }
    Some(numbers)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn windows(arch: Arch, os_version: &str) -> Platform {
        Platform {
            os: Os::Windows,
            arch,
            os_version: os_version.to_owned(),
        }
    }

    fn check(json: &str, platform: &Platform, features: &[&str]) -> bool {
        let rules: Vec<Rule> = serde_json::from_str(json).unwrap();
        allows(&rules, platform, &features.iter().copied().collect())
    }

    fn on_windows(json: &str) -> bool {
        check(json, &windows(Arch::X86_64, "10.0.19045"), &[])
    }

    #[test]
    fn no_rules_means_included() {
        assert!(on_windows("[]"));
    }

    #[test]
    fn the_last_matching_rule_wins() {
        let not_osx = r#"[{"action":"allow"},{"action":"disallow","os":{"name":"osx"}}]"#;
        let not_windows = r#"[{"action":"allow"},{"action":"disallow","os":{"name":"windows"}}]"#;
        let only_osx = r#"[{"action":"allow","os":{"name":"osx"}}]"#;
        let allow_again = r#"[{"action":"disallow"},{"action":"allow"}]"#;

        assert!(on_windows(not_osx));
        assert!(!on_windows(not_windows));
        assert!(!on_windows(only_osx));
        assert!(on_windows(allow_again));
    }

    #[test]
    fn arch_must_match() {
        let rules = r#"[{"action":"allow","os":{"arch":"x86"}}]"#;

        assert!(!on_windows(rules));
        assert!(check(rules, &windows(Arch::X86, "10.0"), &[]));
    }

    #[test]
    fn version_is_a_regular_expression() {
        let ten = r#"[{"action":"allow","os":{"name":"windows","version":"^10\\."}}]"#;
        let broken = r#"[{"action":"allow","os":{"version":"("}}]"#;

        assert!(on_windows(ten));
        assert!(!check(ten, &windows(Arch::X86_64, "6.1.7601"), &[]));
        assert!(!on_windows(broken));
    }

    #[test]
    fn version_range_has_an_inclusive_min_and_exclusive_max() {
        let min = r#"[{"action":"allow","os":{"versionRange":{"min":"10.0.17134"}}}]"#;
        let max = r#"[{"action":"allow","os":{"versionRange":{"max":"10.0.17134"}}}]"#;
        let at = |rules, version| check(rules, &windows(Arch::X86_64, version), &[]);

        assert!(at(min, "10.0.17134") && at(min, "10.0.22631") && at(min, "11.0"));
        assert!(!at(min, "10.0.17133") && !at(min, "6.3.9600"));
        assert!(at(max, "10.0.17133"));
        assert!(!at(max, "10.0.17134"));
        assert!(!at(min, "unknown"));
    }

    #[test]
    fn features_must_be_enabled() {
        let rules = r#"[{"action":"allow","features":{"is_demo_user":true}}]"#;
        let platform = windows(Arch::X86_64, "10.0");

        assert!(!check(rules, &platform, &[]));
        assert!(!check(rules, &platform, &["has_custom_resolution"]));
        assert!(check(rules, &platform, &["is_demo_user"]));
    }

    #[test]
    fn unknown_actions_and_os_names_never_match() {
        let action = r#"[{"action":"maybe"}]"#;
        let name = r#"[{"action":"allow","os":{"name":"beos"}}]"#;
        let ignored = r#"[{"action":"allow"},{"action":"maybe"}]"#;

        assert!(!on_windows(action));
        assert!(!on_windows(name));
        assert!(on_windows(ignored));
    }
}
