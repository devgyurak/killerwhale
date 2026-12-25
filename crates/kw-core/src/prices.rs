//! What tokens cost when they are bought one by one. A plan is paid for in another way, so this only compares.

use crate::transcript::{Mode, Spend, Tokens};

/// When the prices were looked up: for Claude at `platform.claude.com/docs/en/about-claude/pricing`, for the others in Orca,
/// `src/main/codex-usage/codex-model-pricing.ts`.
pub const AS_OF: &str = "2026-12-25";

/// Dollars for a million tokens are the same as millionths of a dollar for one. These are thousandths of that.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Rate {
    input: u32,
    cached: u32,
    written: u32,
    written_long: u32,
    output: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Price {
    rate: Rate,
    /// For all of a request that sends more tokens than this.
    long: Option<(u64, Rate)>,
}

/// Writing to the cache costs Claude's usual share of the input.
const fn claude(input: u32, cached: u32, output: u32) -> Rate {
    Rate { input, cached, written: input / 4 * 5, written_long: input * 2, output }
}

/// Nobody pays for writing to the cache here.
const fn codex(input: u32, cached: u32, output: u32) -> Rate {
    Rate { input, cached, written: input, written_long: input, output }
}

const fn flat(rate: Rate) -> Price {
    Price { rate, long: None }
}

const fn tiered(rate: Rate, above: u64, long: Rate) -> Price {
    Price { rate, long: Some((above, long)) }
}

const LONG_CODEX: u64 = 272_000;

/// Names are without what comes before the family, and without dates.
const CLAUDE: &[(&str, Price)] = &[
    ("fable-5-2", flat(claude(8000, 200, 40_000))),
    ("mythos-5-2", flat(claude(8000, 200, 40_000))),
    ("fable-5-1", flat(claude(10_000, 250, 50_000))),
    ("mythos-5-1", flat(claude(10_000, 250, 50_000))),
    ("fable-5", flat(claude(10_000, 1000, 50_000))),
    ("mythos-5", flat(claude(10_000, 1000, 50_000))),
    ("opus-5-6", flat(claude(4000, 200, 20_000))),
    ("opus-5-5", flat(claude(4000, 200, 20_000))),
    ("opus-5", flat(claude(5000, 500, 25_000))),
    ("opus-4-8", flat(claude(5000, 500, 25_000))),
    ("opus-4-7", flat(claude(5000, 500, 25_000))),
    ("opus-4-6", flat(claude(5000, 500, 25_000))),
    ("opus-4-5", flat(claude(5000, 500, 25_000))),
    ("opus-4-1", flat(claude(15_000, 1500, 75_000))),
    ("opus-4", flat(claude(15_000, 1500, 75_000))),
    ("sonnet-5-6", flat(claude(2000, 100, 10_000))),
    ("sonnet-5-5", flat(claude(2000, 100, 10_000))),
    ("sonnet-5", flat(claude(2000, 200, 10_000))),
    ("sonnet-4-6", flat(claude(3000, 300, 15_000))),
    ("sonnet-4-5", flat(claude(3000, 300, 15_000))),
    ("sonnet-4", flat(claude(3000, 300, 15_000))),
    ("haiku-5-5", tiered(claude(100, 10, 500), 100_000, claude(500, 50, 2500))),
    ("haiku-4-5", flat(claude(1000, 100, 5000))),
];

const CODEX: &[(&str, Price)] = &[
    ("gpt-5", flat(codex(1250, 125, 10_000))),
    ("gpt-5.1", flat(codex(1250, 125, 10_000))),
    ("gpt-5.1-codex", flat(codex(1250, 125, 10_000))),
    ("gpt-5.1-codex-max", flat(codex(1250, 125, 10_000))),
    ("gpt-5.1-codex-mini", flat(codex(250, 25, 2000))),
    ("gpt-5.2", flat(codex(1750, 175, 14_000))),
    ("gpt-5.2-codex", flat(codex(1750, 175, 14_000))),
    ("gpt-5.2-pro", flat(codex(21_000, 21_000, 168_000))),
    ("gpt-5.3", flat(codex(1750, 175, 14_000))),
    ("gpt-5.3-codex", flat(codex(1750, 175, 14_000))),
    ("gpt-5.3-codex-spark", flat(codex(1750, 175, 14_000))),
    ("gpt-5.4", tiered(codex(2500, 250, 15_000), LONG_CODEX, codex(5000, 500, 22_500))),
    ("gpt-5.4-mini", flat(codex(750, 75, 4500))),
    ("gpt-5.4-nano", flat(codex(200, 20, 1250))),
    ("gpt-5.4-pro", tiered(codex(30_000, 30_000, 180_000), LONG_CODEX, codex(60_000, 60_000, 270_000))),
    ("gpt-5.5", tiered(codex(5000, 500, 30_000), LONG_CODEX, codex(10_000, 1000, 45_000))),
    ("gpt-5.5-pro", tiered(codex(30_000, 30_000, 180_000), LONG_CODEX, codex(60_000, 60_000, 270_000))),
    ("gpt-5.6", tiered(codex(4000, 400, 20_000), LONG_CODEX, codex(8000, 800, 30_000))),
    ("gpt-5.6-sol", tiered(codex(4000, 400, 20_000), LONG_CODEX, codex(8000, 800, 30_000))),
    ("gpt-5.6-terra", tiered(codex(2000, 200, 12_000), LONG_CODEX, codex(4000, 400, 18_000))),
    ("gpt-5.6-luna", tiered(codex(200, 20, 1200), LONG_CODEX, codex(400, 40, 1800))),
    ("gpt-6-astra", tiered(codex(10_000, 1000, 50_000), LONG_CODEX, codex(20_000, 2000, 75_000))),
    ("gpt-6-sol", tiered(codex(2000, 200, 10_000), LONG_CODEX, codex(4000, 400, 15_000))),
    ("gpt-6-luna", tiered(codex(100, 10, 500), LONG_CODEX, codex(200, 20, 750))),
    ("gpt-6.1-sol", tiered(codex(2000, 100, 10_000), LONG_CODEX, codex(4000, 200, 15_000))),
    ("gpt-6.1-terra", tiered(codex(1000, 50, 5000), LONG_CODEX, codex(2000, 100, 7500))),
    ("gpt-6.2-sol", tiered(codex(2000, 100, 10_000), LONG_CODEX, codex(4000, 200, 15_000))),
    ("gpt-6.2-astra", tiered(codex(8000, 400, 40_000), LONG_CODEX, codex(16_000, 800, 60_000))),
    ("gpt-6.3-astra", tiered(codex(8000, 400, 40_000), LONG_CODEX, codex(16_000, 800, 60_000))),
];

fn is_date(text: &str) -> bool {
    text.len() == 8 && text.bytes().all(|byte| byte.is_ascii_digit())
}

/// `us.anthropic.claude-opus-4-5-20251101-v1:0` is `opus-4-5`.
fn claude_name(model: &str) -> Option<String> {
    let model = model.to_lowercase().replace(['.', '@'], "-");
    let parts: Vec<&str> = model.split(['-', ':', '[']).collect();
    let family = parts.iter().position(|part| ["fable", "mythos", "opus", "sonnet", "haiku"].contains(part))?;
    let version = parts[family + 1..].iter().take(2);
    let version = version.take_while(|part| !is_date(part) && part.parse::<u8>().is_ok());
    let version: Vec<&str> = version.copied().collect();
    // The third generation had its number in front of the family, and nobody uses it any more.
    (!version.is_empty()).then(|| format!("{}-{}", parts[family], version.join("-")))
}

/// `openai/gpt-5.6-sol-high` is `gpt-5.6-sol`. The rules are those of Orca,
/// `src/main/codex-usage/codex-model-pricing.ts`.
fn codex_name(model: &str) -> Option<String> {
    const EFFORTS: &[&str] = &["minimal", "low", "medium", "high", "xhigh", "auto", "none"];
    let model = model.to_lowercase();
    let mut model = model.rsplit('/').next().unwrap_or_default().trim();
    if let Some((name, effort)) = model.strip_suffix(')').and_then(|model| model.split_once('(')) {
        // Something else in there may be another price.
        let effort = effort.trim();
        (EFFORTS.contains(&effort) || matches!(effort, "max" | "ultra")).then_some(())?;
        model = name.trim();
    }
    let without_effort = |model: &str| {
        let (name, effort) = model.rsplit_once('-')?;
        EFFORTS.contains(&effort).then_some(name.len())
    };
    while let Some(end) = without_effort(model) {
        model = &model[..end];
    }
    // A date such as `-2026-08-07`.
    let start = model.len().saturating_sub(11);
    let has_date = model.get(start..).is_some_and(|end| {
        let digits = end.bytes().filter(u8::is_ascii_digit).count();
        end.len() == 11 && digits == 8 && end.starts_with('-')
    });
    let model = if has_date { &model[..start] } else { model };
    Some(if model == "gpt-5-codex" { "gpt-5" } else { model }.to_owned())
}

/// A variant of a model that is known costs the same, but not a variant of the first or of a cheap one, for which Orca has
/// no rule either.
fn codex_price(model: &str) -> Option<Price> {
    const EXACT: &[&str] = &["gpt-5", "gpt-5.6", "gpt-6.1-terra", "gpt-6.2-astra", "gpt-6.2-sol", "gpt-6.3-astra"];
    let name = codex_name(model)?;
    let is_variant =
        |known: &str| !EXACT.contains(&known) && name.strip_prefix(known).is_some_and(|rest| rest.starts_with('-'));
    let is_it = |known: &str| known == name || is_variant(known);
    let fitting = CODEX.iter().filter(|(known, _)| is_it(known));
    fitting.max_by_key(|(known, _)| known.len()).map(|(_, price)| *price)
}

fn price_of(model: &str) -> Option<Price> {
    if let Some(name) = claude_name(model) {
        return CLAUDE.iter().find(|(known, _)| *known == name).map(|(_, price)| *price);
    }
    codex_price(model)
}

/// Millionths of a dollar. None when nobody knows the price of this model.
pub fn cost_of(spend: &Spend) -> Option<u64> {
    if spend.micros.is_some() {
        return spend.micros;
    }
    let price = price_of(spend.model.as_deref()?)?;
    let Tokens { input, cached, written, written_long, output } = spend.tokens;
    let is_long = |above: u64| spend.mode != Mode::Sum && spend.tokens.prompt() > above;
    let rate = price.long.filter(|(above, _)| is_long(*above)).map_or(price.rate, |(_, rate)| rate);
    let parts = [
        (input, rate.input),
        (cached, rate.cached),
        (written, rate.written),
        (written_long, rate.written_long),
        (output, rate.output),
    ];
    let sum = parts.iter().map(|(count, rate)| u128::from(*count) * u128::from(*rate)).sum::<u128>();
    // All that can be answered faster costs twice as much then.
    let sum = if spend.mode == Mode::Fast { sum * 2 } else { sum };
    Some(u64::try_from(sum.div_ceil(1000)).unwrap_or(u64::MAX))
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    fn spend(model: &str, tokens: Tokens) -> Spend {
        Spend { key: None, turn: None, at: None, model: Some(model.into()), tokens, micros: None, mode: Mode::Usual }
    }

    const MILLION: Tokens =
        Tokens { input: 1_000_000, cached: 1_000_000, written: 1_000_000, written_long: 1_000_000, output: 1_000_000 };

    #[rstest]
    #[case::opus("claude-opus-5-6", 4_000_000 + 200_000 + 5_000_000 + 8_000_000 + 20_000_000)]
    #[case::with_a_date("claude-opus-4-5-20251101", 5_000_000 + 500_000 + 6_250_000 + 10_000_000 + 25_000_000)]
    #[case::first_of_a_generation("claude-sonnet-4-20250514", 3_000_000 + 300_000 + 3_750_000 + 6_000_000 + 15_000_000)]
    #[case::elsewhere("us.anthropic.claude-fable-5-2-v1:0", 8_000_000 + 200_000 + 10_000_000 + 16_000_000 + 40_000_000)]
    #[case::long_window("claude-sonnet-5-6[1m]", 2_000_000 + 100_000 + 2_500_000 + 4_000_000 + 10_000_000)]
    #[case::long_haiku("claude-haiku-5-5", 500_000 + 50_000 + 625_000 + 1_000_000 + 2_500_000)]
    fn given_model_of_claude_when_pricing_then_it_is_what_its_makers_ask_for(#[case] model: &str, #[case] micros: u64) {
        // Given
        let answer = spend(model, MILLION);

        // When
        let cost = cost_of(&answer);

        // Then
        assert_eq!(cost, Some(micros));
    }

    #[rstest]
    #[case::short("gpt-5.6-sol", 200_000, 72_000, 1_000_000 * 4 / 5 + 28_800 + 20_000)]
    #[case::long("gpt-5.6-sol", 200_001, 72_000, 1_600_008 + 57_600 + 30_000)]
    #[case::with_effort("openai/gpt-5.6-sol-xhigh", 200_000, 72_000, 848_800)]
    #[case::efforts_in_a_row("gpt-5.6-sol-high-auto", 200_000, 72_000, 848_800)]
    #[case::effort_in_brackets("gpt-5.6-sol (ultra)", 200_000, 72_000, 848_800)]
    #[case::variant("gpt-5.6-sol-fast", 200_000, 72_000, 848_800)]
    #[case::first_of_its_name("gpt-5-codex", 200_000, 72_000, 269_000)]
    #[case::with_a_date("gpt-5-2025-08-07", 200_000, 72_000, 250_000 + 9000 + 10_000)]
    fn given_model_of_codex_when_pricing_then_a_long_request_costs_more_as_a_whole(
        #[case] model: &str,
        #[case] input: u64,
        #[case] cached: u64,
        #[case] micros: u64,
    ) {
        // Given
        let tokens = Tokens { input, cached, output: 1000, ..Tokens::default() };

        // When
        let cost = cost_of(&spend(model, tokens));

        // Then
        assert_eq!(cost, Some(micros));
    }

    #[rstest]
    #[case::newer("claude-opus-9")]
    #[case::newer_codex("gpt-9-sol")]
    #[case::variant_with_its_own_price("gpt-5.6-mercury")]
    #[case::unknown_in_brackets("gpt-5.6-sol (turbo)")]
    #[case::another("gemini-3-pro")]
    #[case::made_up("<synthetic>")]
    #[case::wide("모델-모델-모델")]
    fn given_model_nobody_knows_when_pricing_then_no_price_is_made_up(#[case] model: &str) {
        // Given
        let answer = spend(model, MILLION);

        // When
        let cost = cost_of(&answer);

        // Then
        assert_eq!(cost, None);
    }

    #[test]
    fn given_answer_that_was_faster_or_already_priced_when_pricing_then_that_counts() {
        // Given
        let tokens = Tokens { output: 1000, ..Tokens::default() };
        let fast = Spend { mode: Mode::Fast, ..spend("claude-opus-5-6", tokens) };
        let told = Spend { micros: Some(7), ..spend("claude-opus-5-6", tokens) };

        // When
        let costs = [cost_of(&fast), cost_of(&told)];

        // Then
        assert_eq!(costs, [Some(40_000), Some(7)]);
    }
}
