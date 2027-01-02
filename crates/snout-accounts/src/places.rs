//! Where a provider with several places takes its requests.

/// One place of a provider. A key works at the one it was made for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
    pub label: &'static str,
    pub url: &'static str,
    /// A plan whose terms allow a person's own turns in a coding tool, and no
    /// scripts, backends or background work.
    pub is_interactive_only: bool,
}

const fn place(label: &'static str, url: &'static str, is_interactive_only: bool) -> Place {
    Place {
        label,
        url,
        is_interactive_only,
    }
}

/// Alibaba's: Model Studio's regions, billed by use, and its two plans, which
/// have keys and addresses of their own.
pub const ALIBABA: [Place; 7] = [
    place(
        "Singapore",
        "https://dashscope-intl.aliyuncs.com/compatible-mode/v1",
        false,
    ),
    place(
        "China (Beijing)",
        "https://dashscope.aliyuncs.com/compatible-mode/v1",
        false,
    ),
    place(
        "US (Virginia)",
        "https://dashscope-us.aliyuncs.com/compatible-mode/v1",
        false,
    ),
    place(
        "Coding Plan",
        "https://coding-intl.dashscope.aliyuncs.com/v1",
        true,
    ),
    place(
        "Coding Plan (China)",
        "https://coding.dashscope.aliyuncs.com/v1",
        true,
    ),
    place(
        "Token Plan",
        "https://token-plan.ap-southeast-1.maas.aliyuncs.com/compatible-mode/v1",
        true,
    ),
    place(
        "Token Plan (China)",
        "https://token-plan.cn-beijing.maas.aliyuncs.com/compatible-mode/v1",
        true,
    ),
];

/// The place at `url`, whether or not a slash ends it.
pub fn place_at(url: &str) -> Option<Place> {
    let url = url.trim().trim_end_matches('/');
    ALIBABA
        .into_iter()
        .find(|place| place.url.eq_ignore_ascii_case(url))
}

/// Whether the terms of the place at `url` keep a key there to a person's own
/// turns: nothing may use it in the background.
pub fn is_interactive_only(url: &str) -> bool {
    place_at(url).is_some_and(|place| place.is_interactive_only)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plan_s_address_is_for_a_person_s_own_turns() {
        assert!(is_interactive_only(
            "https://coding-intl.dashscope.aliyuncs.com/v1/"
        ));
        assert!(!is_interactive_only(ALIBABA[0].url));
        assert!(!is_interactive_only("https://api.openai.com/v1"));
    }
}
