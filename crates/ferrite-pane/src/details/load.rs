//! The details card's Machine load group: the CPU, memory and disk of the
//! machine the Thread runs on, read by its Server every [`READ_EVERY`]
//! while the card draws the group, and never otherwise.

use std::sync::mpsc::TryRecvError;

use ferrite_client::cockpit::Cockpit;
use ferrite_core::disk;
use ferrite_core::machine_load::{
    gigabytes, Gauge, MachineLoad, Pressure, LANDED_EVERY, MEMORY_GB, READ_EVERY,
};
use ferrite_core::MachineId;
use ferrite_ui::components::{meter, tabular, Tip};
use ferrite_ui::theme::*;
use gpui::prelude::*;
use gpui::{div, px, rgb, AnyElement, Context, Entity, SharedString, Task};

/// What the last read of the group's machine said, and the read or the
/// wait before the next one.
#[derive(Default)]
pub struct LoadReads {
    machine: Option<MachineId>,
    load: Option<MachineLoad>,
    beat: Option<Task<()>>,
}

impl LoadReads {
    /// The load of `machine` as last read, for a card that draws it now:
    /// the next read starts once the last is [`READ_EVERY`] old. None until the
    /// first lands, and from a Server too old to say.
    pub fn drawn(
        &mut self,
        machine: MachineId,
        model: &Entity<Cockpit>,
        cx: &mut Context<Self>,
    ) -> Option<MachineLoad> {
        if self.machine != Some(machine) {
            *self = Self {
                machine: Some(machine),
                ..Self::default()
            };
        }
        if self.beat.is_none() {
            let asked = model.update(cx, |cockpit, _| cockpit.machine_load(machine));
            self.beat = Some(cx.spawn(async move |this, cx| {
                // Looked for, never waited on: under a headless window this
                // thread is the one that hears the reply.
                let load = loop {
                    match asked.as_ref().map(|asked| asked.try_recv()) {
                        Ok(Err(TryRecvError::Empty)) => {
                            cx.background_executor().timer(LANDED_EVERY).await
                        }
                        Ok(Ok(load)) => break load.ok(),
                        _ => break None,
                    }
                };
                let landed = this.update(cx, |this, cx| {
                    this.load = load;
                    cx.notify();
                });
                if landed.is_ok() {
                    cx.background_executor().timer(READ_EVERY).await;
                    let _ = this.update(cx, |this, cx| {
                        this.beat = None;
                        cx.notify();
                    });
                }
            }));
        }
        self.load.clone()
    }

    /// The card no longer draws the group: what it read is old by the time
    /// it does again.
    pub fn hidden(&mut self) {
        if self.machine.is_some() {
            *self = Self::default();
        }
    }
}

/// The group's rows, each its name and reading over its meter.
pub(super) fn rows(load: &MachineLoad) -> Vec<AnyElement> {
    let cpu = load.cpu.map(|cpu| {
        row(
            "cpu",
            "CPU".into(),
            format!("{}%", cpu.percent),
            f32::from(cpu.percent) / 100.,
            cpu.pressure.unwrap_or_default(),
            cpu.tasks_per_core
                .map(|tasks| format!("{tasks:.1} tasks per core, last minute")),
        )
    });
    let memory = load.tightest_memory().map(|(_, gauge)| {
        let facts: Vec<_> = load
            .memories()
            .map(|(name, gauge)| free(name, gauge, MEMORY_GB))
            .collect();
        row(
            "memory",
            "Memory".into(),
            of(gauge, MEMORY_GB),
            gauge.share(),
            gauge.pressure,
            Some(facts.join(" \u{b7} ")),
        )
    });
    let disk = load.disks.first().map(|tightest| {
        let name = |name: &Option<String>| name.clone().unwrap_or_else(|| "Disk".into());
        let facts: Vec<_> = load
            .disks
            .iter()
            .map(|disk| free(&name(&disk.name), disk.space, disk::GB))
            .collect();
        row(
            "disk",
            match &tightest.name {
                Some(name) => format!("Disk {name}"),
                None => "Disk".into(),
            },
            of(tightest.space, disk::GB),
            tightest.space.share(),
            tightest.space.pressure,
            Some(facts.join(" \u{b7} ")),
        )
    });
    [cpu, memory, disk].into_iter().flatten().collect()
}

/// `54 / 64 GB`.
fn of(gauge: Gauge, unit: u64) -> String {
    format!(
        "{} / {} GB",
        gigabytes(gauge.used, unit),
        gigabytes(gauge.total, unit)
    )
}

/// `Memory 10 GB free`.
fn free(name: &str, gauge: Gauge, unit: u64) -> String {
    format!("{name} {} GB free", gigabytes(gauge.free(), unit))
}

fn row(
    id: &'static str,
    name: String,
    reading: String,
    share: f32,
    pressure: Pressure,
    facts: Option<String>,
) -> AnyElement {
    let (ink, bar) = match pressure {
        Pressure::None => (TEXT_3, TEXT_2),
        Pressure::Elevated => (WARN, WARN),
        Pressure::Severe => (DANGER, DANGER),
    };
    let selector: SharedString = format!("details-load-{id}").into();
    div()
        .id(selector.clone())
        .debug_selector(move || selector.to_string())
        .px(px(S4))
        .pb(px(S3))
        .child(
            div()
                .flex()
                .justify_between()
                .gap(px(S4))
                .text_size(px(T_SM))
                .line_height(px(LH_SM))
                .text_color(rgb(TEXT_3))
                .child(div().min_w_0().truncate().child(name))
                .child(
                    tabular(div())
                        .flex_shrink_0()
                        .text_color(rgb(ink))
                        .child(reading),
                ),
        )
        .child(meter(share, bar).mt(px(METER_TOP)))
        .when_some(facts, |row, facts| row.tip(facts))
        .into_any_element()
}
