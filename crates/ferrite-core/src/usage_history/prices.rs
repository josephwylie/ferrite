//! What each model costs at its vendor's API, in US dollars for a million
//! tokens, read on 2026-12-22 from
//! <https://platform.claude.com/docs/en/about-claude/pricing> and
//! <https://developers.openai.com/api/docs/pricing>. A model those pages do
//! not list, or do not list at a speed, has no price here.

use super::{Kind, Speed, Tokens};
use crate::provider::Provider;

struct Rate {
    model: &'static str,
    input: f64,
    cached: f64,
    output: f64,
    /// What a cache write costs, as a multiple of the input: for the short
    /// life (Claude 5 minutes, OpenAI 30) and the long (1 hour, 12).
    written: f64,
    written_long: f64,
    /// The price at each speed, as a multiple of the standard one.
    fast: Option<f64>,
    ultrafast: Option<f64>,
    long: Option<Long>,
}

/// The dearer price of a request whose prompt is `over` this many tokens,
/// as multiples of the usual one.
#[derive(Clone, Copy)]
struct Long {
    over: u64,
    input: f64,
    output: f64,
    /// It is listed at the faster speeds too.
    at_speed: bool,
}

/// A model whose cache writes are not listed apart: they are input. So are
/// cache reads where the page lists none (the pro models).
const fn rate(model: &'static str, input: f64, cached: f64, output: f64) -> Rate {
    Rate { model, input, cached, output, written: 1.0, written_long: 1.0, fast: None, ultrafast: None, long: None }
}

const fn claude(model: &'static str, input: f64, cached: f64, output: f64) -> Rate {
    rate(model, input, cached, output).writes(1.25, 2.0)
}

const fn gpt(model: &'static str, input: f64, cached: f64, output: f64) -> Rate {
    rate(model, input, cached, output).writes(1.25, 2.5)
}

impl Rate {
    const fn writes(self, written: f64, written_long: f64) -> Self {
        Self { written, written_long, ..self }
    }

    const fn fast(self, times: f64) -> Self {
        Self { fast: Some(times), ..self }
    }

    const fn ultrafast(self, times: f64) -> Self {
        Self { ultrafast: Some(times), ..self }
    }

    const fn long(self, long: Long) -> Self {
        Self { long: Some(long), ..self }
    }
}

const HAIKU: Long = Long { over: 100_000, input: 5.0, output: 5.0, at_speed: false };
const GPT: Long = Long { over: 272_000, input: 2.0, output: 1.5, at_speed: true };
const GPT_STANDARD: Long = Long { at_speed: false, ..GPT };

const CLAUDE: &[Rate] = &[
    claude("claude-fable-5-2", 8.0, 0.20, 40.0).fast(2.0),
    claude("claude-mythos-5-2", 8.0, 0.20, 40.0).fast(2.0),
    claude("claude-fable-5-1", 10.0, 0.25, 50.0),
    claude("claude-mythos-5-1", 10.0, 0.25, 50.0),
    claude("claude-fable-5", 10.0, 1.0, 50.0),
    claude("claude-mythos-5", 10.0, 1.0, 50.0),
    claude("claude-opus-5-6", 4.0, 0.20, 20.0).fast(2.0),
    claude("claude-opus-5-5", 4.0, 0.20, 20.0).fast(2.0),
    claude("claude-opus-5", 5.0, 0.50, 25.0).fast(2.0),
    claude("claude-opus-4-8", 5.0, 0.50, 25.0),
    claude("claude-opus-4-7", 5.0, 0.50, 25.0),
    claude("claude-opus-4-6", 5.0, 0.50, 25.0),
    claude("claude-opus-4-5", 5.0, 0.50, 25.0),
    claude("claude-opus-4-1", 15.0, 1.50, 75.0),
    claude("claude-opus-4", 15.0, 1.50, 75.0),
    claude("claude-sonnet-5-6", 2.0, 0.10, 10.0),
    claude("claude-sonnet-5-5", 2.0, 0.10, 10.0),
    claude("claude-sonnet-5", 2.0, 0.20, 10.0),
    claude("claude-sonnet-4-6", 3.0, 0.30, 15.0),
    claude("claude-sonnet-4-5", 3.0, 0.30, 15.0),
    claude("claude-sonnet-4", 3.0, 0.30, 15.0),
    claude("claude-haiku-5-5", 0.10, 0.01, 0.50).long(HAIKU),
    claude("claude-haiku-4-5", 1.0, 0.10, 5.0),
];

const OPENAI: &[Rate] = &[
    gpt("gpt-6.3-astra", 8.0, 0.40, 40.0).fast(2.0).long(GPT),
    // Ultrafast on 6.2 is a promotion's price, to 2027-02-28.
    gpt("gpt-6.2-astra", 8.0, 0.40, 40.0).fast(2.0).ultrafast(3.0).long(GPT),
    gpt("gpt-6.2-sol", 2.0, 0.10, 10.0).fast(2.0).ultrafast(3.0).long(GPT),
    gpt("gpt-6.1-sol", 2.0, 0.10, 10.0).fast(2.0).ultrafast(6.0).long(GPT),
    gpt("gpt-6.1-terra", 1.0, 0.05, 5.0).fast(2.0).long(GPT),
    gpt("gpt-6-astra", 10.0, 1.0, 50.0).fast(2.0).ultrafast(6.0).long(GPT),
    gpt("gpt-6-sol", 2.0, 0.20, 10.0).fast(2.0).long(GPT),
    gpt("gpt-6-luna", 0.10, 0.01, 0.50).fast(2.0).long(GPT),
    gpt("gpt-5.6-sol", 5.0, 0.50, 30.0).fast(2.0).long(GPT),
    gpt("gpt-5.6-terra", 2.0, 0.20, 12.0).fast(2.0).long(GPT),
    gpt("gpt-5.6-luna", 0.20, 0.02, 1.20).fast(2.0).long(GPT),
    rate("gpt-5.5", 5.0, 0.50, 30.0).fast(2.5).long(GPT_STANDARD),
    rate("gpt-5.5-pro", 30.0, 30.0, 180.0).long(GPT_STANDARD),
    rate("gpt-5.4-pro", 30.0, 30.0, 180.0).long(GPT_STANDARD),
    rate("gpt-5.2-pro", 21.0, 21.0, 168.0),
    rate("gpt-5.4", 2.50, 0.25, 15.0).fast(2.0).long(GPT_STANDARD),
    rate("gpt-5.4-mini", 0.75, 0.075, 4.50).fast(2.0),
    rate("gpt-5.4-nano", 0.20, 0.02, 1.25),
    rate("gpt-5.3-codex", 1.75, 0.175, 14.0).fast(2.0),
    rate("gpt-5.2", 1.75, 0.175, 14.0).fast(2.0),
    rate("gpt-5.1", 1.25, 0.125, 10.0).fast(2.0),
    rate("gpt-4.1", 2.0, 0.50, 8.0).fast(1.75),
    rate("gpt-4.1-mini", 0.40, 0.10, 1.60).fast(1.75),
    rate("gpt-4o", 2.50, 1.25, 10.0).fast(1.7),
    rate("gpt-4o-mini", 0.15, 0.075, 0.60).fast(5.0 / 3.0),
];

/// A model as a history file names it without its snapshot's date or its
/// context's length: `claude-haiku-4-5-20251001`, `claude-opus-5-6[1m]` and
/// `gpt-5.4-2026-03-05` are `claude-haiku-4-5`, `claude-opus-5-6` and
/// `gpt-5.4`.
pub fn undated(model: &str) -> &str {
    let model = model.split('[').next().unwrap_or(model);
    ["-dddddddd", "-dddd-dd-dd"]
        .into_iter()
        .find_map(|date| {
            let (name, end) = model.split_at_checked(model.len().checked_sub(date.len())?)?;
            let fits = |(is, wanted): (u8, u8)| if wanted == b'd' { is.is_ascii_digit() } else { is == wanted };
            end.bytes().zip(date.bytes()).all(fits).then_some(name)
        })
        .unwrap_or(model)
}

fn find(provider: Provider, model: &str) -> Option<&'static Rate> {
    let rates = match provider {
        Provider::Claude => CLAUDE,
        Provider::Codex => OPENAI,
        Provider::Grok | Provider::Gemini => return None,
    };
    rates.iter().find(|rate| rate.model == undated(model))
}

/// Whether a request with a prompt of `prompt` tokens pays the dearer
/// price of its model.
pub fn long(provider: Provider, model: &str, prompt: u64) -> bool {
    find(provider, model).and_then(|rate| rate.long).is_some_and(|long| prompt > long.over)
}

/// What some tokens cost, in dollars, by how they are charged.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Cost {
    pub input: f64,
    pub cached: f64,
    pub written: f64,
    pub output: f64,
    /// What reading the cache saved over sending that input anew.
    pub saved: f64,
}

impl Cost {
    pub fn total(&self) -> f64 {
        self.input + self.cached + self.written + self.output
    }

    pub fn add(&mut self, other: &Cost) {
        self.input += other.input;
        self.cached += other.cached;
        self.written += other.written;
        self.output += other.output;
        self.saved += other.saved;
    }
}

/// What `tokens` of `kind` cost at the API; `None` where the table has no
/// price for them.
pub fn cost(kind: &Kind, tokens: &Tokens) -> Option<Cost> {
    let rate = find(kind.provider, &kind.model)?;
    let speed = match kind.speed {
        Speed::Standard => 1.0,
        Speed::Fast => rate.fast?,
        Speed::Ultrafast => rate.ultrafast?,
        Speed::Unknown => return None,
    };
    let (input, output) = match kind.long {
        false => (speed, speed),
        true => {
            let long = rate.long.filter(|long| long.at_speed || kind.speed == Speed::Standard)?;
            (speed * long.input, speed * long.output)
        }
    };
    let price = |tokens: u64, rate: f64| tokens as f64 * rate / 1e6;
    let cached = price(tokens.cached, rate.cached * input);
    Some(Cost {
        input: price(tokens.input, rate.input * input),
        cached,
        written: price(tokens.written, rate.input * input * rate.written) + price(tokens.written_long, rate.input * input * rate.written_long),
        output: price(tokens.output, rate.output * output),
        saved: price(tokens.cached, rate.input * input) - cached,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const EACH: Tokens = Tokens {
        input: 1_000_000,
        cached: 1_000_000,
        written: 1_000_000,
        written_long: 1_000_000,
        output: 1_000_000,
    };

    fn kind(provider: Provider, model: &str) -> Kind {
        Kind { provider, model: model.into(), speed: Speed::Standard, long: false }
    }

    fn near(a: f64, b: f64) {
        assert!((a - b).abs() < 1e-9, "{a} is not {b}");
    }

    /// The pages' own rows: Opus 5.6 at $4, $0.20, $5, $8 and $20; GPT-6.3
    /// Astra past 272,000 tokens at $16, $0.80, $20, $40 and $60; GPT-5.5
    /// fast at $12.50, with no price of its own for a write; GPT-5.5 Pro past
    /// 272,000 at $60 and $270, with none for the cache; GPT-4o fast at
    /// $4.25, $2.125 and $17.
    #[test]
    fn a_million_tokens_of_each_kind_cost_what_the_page_says() {
        let opus = cost(&kind(Provider::Claude, "claude-opus-5-6"), &EACH).unwrap();
        for (said, page) in [(opus.input, 4.0), (opus.cached, 0.2), (opus.written, 13.0), (opus.output, 20.0), (opus.saved, 3.8)] {
            near(said, page);
        }
        let astra = Kind { long: true, ..kind(Provider::Codex, "gpt-6.3-astra") };
        let astra = cost(&astra, &EACH).unwrap();
        for (said, page) in [(astra.input, 16.0), (astra.cached, 0.8), (astra.written, 60.0), (astra.output, 60.0)] {
            near(said, page);
        }
        let fast = Kind { speed: Speed::Fast, ..kind(Provider::Codex, "gpt-5.5") };
        let fast = cost(&fast, &EACH).unwrap();
        near(fast.input, 12.5);
        near(fast.written, 25.0);
        let pro = Kind { long: true, ..kind(Provider::Codex, "gpt-5.5-pro") };
        let pro = cost(&pro, &EACH).unwrap();
        for (said, page) in [(pro.input, 60.0), (pro.cached, 60.0), (pro.output, 270.0), (pro.saved, 0.0)] {
            near(said, page);
        }
        let omni = Kind { speed: Speed::Fast, ..kind(Provider::Codex, "gpt-4o") };
        let omni = cost(&omni, &EACH).unwrap();
        for (said, page) in [(omni.input, 4.25), (omni.cached, 2.125), (omni.output, 17.0)] {
            near(said, page);
        }
    }

    #[test]
    fn a_dated_or_widened_name_is_its_models() {
        for name in ["claude-haiku-4-5-20251001", "claude-haiku-4-5", "claude-haiku-4-5[1m]"] {
            near(cost(&kind(Provider::Claude, name), &EACH).unwrap().input, 1.0);
        }
        near(cost(&kind(Provider::Codex, "gpt-5.4-2026-03-05"), &EACH).unwrap().input, 2.5);
    }

    #[test]
    fn what_no_page_lists_has_no_price() {
        for model in ["claude-opus-9", "claude-opus-5-60", "qwen3-coder-30b"] {
            assert_eq!(cost(&kind(Provider::Claude, model), &EACH), None, "{model}");
        }
        assert_eq!(cost(&Kind { speed: Speed::Fast, ..kind(Provider::Claude, "claude-haiku-4-5") }, &EACH), None);
        assert_eq!(cost(&Kind { speed: Speed::Fast, long: true, ..kind(Provider::Codex, "gpt-5.5") }, &EACH), None);
    }

    #[test]
    fn only_a_model_priced_by_length_has_a_long_prompt() {
        assert!(long(Provider::Claude, "claude-haiku-5-5", 100_001));
        assert!(!long(Provider::Claude, "claude-haiku-5-5", 100_000));
        assert!(!long(Provider::Claude, "claude-opus-5-6", 900_000));
        assert!(long(Provider::Codex, "gpt-6-sol", 272_001));
    }
}
