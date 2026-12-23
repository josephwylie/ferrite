use std::time::{Duration, Instant};

use ferrite_core::activity::ExecutionEvent;
use ferrite_core::checkout::WorkspaceChoice;
use ferrite_core::disk::slow::{self, Call, Took};
use ferrite_core::provider::Provider;
use ferrite_core::{SessionEvent, TurnOutcome};

use crate::fixture;
use crate::scenarios::{self, ms, percentile, Transcript};
use crate::window::Served;
use crate::Sample;

/// A wait this long is a freeze a person sees.
const STALL_MS: f64 = 100.0;

const PROMPTS: usize = 50;

const WORDS: usize = 40;

const AGENT_PACE: Duration = Duration::from_millis(25);

pub fn during_stream() -> Sample {
    let drawn = scenarios::stream(Transcript::Heavy, 0);
    let mut sample = summary(&slow::take());
    sample.errors += drawn.errors;
    sample.work = format!("{}; {}", drawn.work, sample.work);
    sample
}

/// `PROMPTS` turns of `WORDS` words; with `steered`, one turn that takes a
/// prompt after every `WORDS` words.
pub fn during_prompts(steered: bool) -> Sample {
    let dir = fixture::scratch("pump-disk");
    let checkout = fixture::checkout();
    let mut served = Served::start(&dir.join("threads"));
    let machine = served.core.first_machine();
    let key = served
        .core
        .open(machine, Provider::Claude, WorkspaceChoice::Main { checkout })
        .expect("open the Thread");
    let thread = key.thread();
    served.await_session(thread);
    let feeds = served.feeds.clone();
    let end_turn = || {
        Served::feed(
            &feeds,
            thread,
            SessionEvent::TurnEnded { outcome: TurnOutcome::Completed, cost_usd: None },
        );
    };
    let mut sent = Vec::new();
    let mut run = |served: &mut Served, prompt: usize| {
        let said = format!("Prompt {prompt}: carry on with the reconcile work.");
        sent.push(Instant::now());
        if steered && prompt > 0 {
            let _ = served.core.queue(key, said);
        } else {
            let _ = served.core.send(key, said);
        }
        for word in 0..WORDS {
            std::thread::sleep(AGENT_PACE);
            let text = format!(" w{prompt}-{word}");
            let id = format!("msg-{prompt}");
            Served::feed(&feeds, thread, fixture::main_content(&id, ExecutionEvent::TextDelta { text }));
            served.core.pump();
        }
        if !steered {
            end_turn();
        }
    };
    run(&mut served, 0);
    slow::take();
    for prompt in 1..=PROMPTS {
        run(&mut served, prompt);
    }
    std::thread::sleep(Duration::from_millis(500));
    let mut sample = summary(&slow::take());
    // A steered turn is still running, and its last prompts may wait for the
    // log: up to the flush interval, or for as long as the drive stalls.
    end_turn();
    let log = dir.join("threads").join(thread.to_string()).join("log.jsonl");
    let recorded = || {
        let log = std::fs::read_to_string(&log).expect("read the log");
        let recorded: Vec<&str> = log.lines().filter(|line| !line.contains("\"prompt_held\"")).collect();
        let is_recorded = |prompt: &usize| recorded.iter().any(|line| line.contains(&format!("Prompt {prompt}: ")));
        (1..=PROMPTS).filter(is_recorded).count()
    };
    let gives_up = Instant::now() + Duration::from_secs(60);
    let mut kept = recorded();
    while kept < PROMPTS && Instant::now() < gives_up {
        std::thread::sleep(Duration::from_millis(100));
        served.core.pump();
        kept = recorded();
    }
    let handed = fixture::HANDED.lock().unwrap();
    let to_agent: Vec<f64> = sent.iter().zip(handed.iter()).skip(1).map(|(sent, handed)| ms(*handed - *sent)).collect();
    sample.set("to_agent_p50_ms", percentile(&to_agent, 0.5));
    sample.set("to_agent_p95_ms", percentile(&to_agent, 0.95));
    sample.set("to_agent_max_ms", percentile(&to_agent, 1.0));
    sample.errors = (PROMPTS - kept + handed.len().abs_diff(sent.len())) as u64;
    sample.work = format!(
        "{kept} of {PROMPTS} prompts in the log, {} handed to the agent; {}",
        handed.len() - 1,
        sample.work
    );
    sample
}

/// The pump is the thread whose passes were kept. Each of its calls also
/// goes to stderr, for a distribution over several runs.
fn summary(calls: &[Took]) -> Sample {
    let mut sample = Sample::default();
    let passes: Vec<&Took> = calls.iter().filter(|took| took.call == Call::Pass).collect();
    let (Some(first), Some(last)) = (passes.first(), passes.last()) else {
        sample.errors = 1;
        return sample;
    };
    let wall = ms(last.at + last.took - first.at);
    let pump = first.thread;
    let busy = ms(passes.iter().map(|pass| pass.took).sum());
    let held: Vec<f64> = passes.iter().map(|pass| ms(pass.took)).collect();
    sample.set("pass_p95_ms", percentile(&held, 0.95));
    sample.set("pass_max_ms", percentile(&held, 1.0));
    sample.set("pump_busy_ms", busy);
    for pass in passes.iter().filter(|pass| ms(pass.took) > STALL_MS) {
        let disk: Duration = calls
            .iter()
            .filter(|took| {
                took.call != Call::Pass && took.thread == pump && took.at >= pass.at && took.at < pass.at + pass.took
            })
            .map(|took| took.took)
            .sum();
        eprintln!("SLOWPASS at {:.0} took {:.1} disk {:.1}", ms(pass.at - first.at), ms(pass.took), ms(disk));
    }
    let mut on_pump = 0.0;
    for (call, name) in [
        (Call::Sync, "sync"),
        (Call::Rename, "rename"),
        (Call::Create, "create"),
        (Call::Log, "log_write"),
        (Call::Look, "look"),
    ] {
        let kept: Vec<&Took> = calls.iter().filter(|took| took.call == call).collect();
        let (mine, others): (Vec<&Took>, Vec<&Took>) = kept.iter().partition(|took| took.thread == pump);
        for took in &mine {
            eprintln!("DISKCALL pump {name} {:.3} {}", ms(took.took), took.behind_sync);
        }
        for took in &others {
            eprintln!("DISKCALL worker {name} {:.3} {}", ms(took.took), took.behind_sync);
        }
        let mine: Vec<f64> = mine.iter().map(|took| ms(took.took)).collect();
        if mine.is_empty() {
            continue;
        }
        on_pump += mine.iter().sum::<f64>();
        sample.set(&format!("{name}_n"), mine.len() as f64);
        sample.set(&format!("{name}_p50_ms"), percentile(&mine, 0.5));
        sample.set(&format!("{name}_p95_ms"), percentile(&mine, 0.95));
        sample.set(&format!("{name}_max_ms"), percentile(&mine, 1.0));
        sample.set(&format!("{name}_stalls"), mine.iter().filter(|took| **took > STALL_MS).count() as f64);
    }
    sample.set("disk_ms", on_pump);
    sample.set("disk_share_of_wall", on_pump / wall);
    sample.set("disk_share_of_pump", on_pump / busy);
    sample.work = format!("{} pump passes over {:.1} s", passes.len(), wall / 1e3);
    sample
}
