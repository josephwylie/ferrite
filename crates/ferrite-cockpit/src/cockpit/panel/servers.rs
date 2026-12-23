//! The Overview's Servers group: what the Thread's agent has listening on
//! its machine (`Cockpit::local_servers`), read while the Overview or the
//! Browser's empty tab shows them.
//! A press opens one in the Thread's Browser. That Browser runs on this
//! computer, so a server on another machine is named and not opened.

use super::overview::{OverviewEvent, OverviewView};
use super::*;
use ferrite_client::cockpit::Cockpit;
use ferrite_core::local_server::LocalServer;
use ferrite_ui::components::Tip as _;
use ferrite_ui::group::{group, group_row};
use ferrite_ui::status_mark::Mark;

/// How often they are read while they show (T3's `POLL_INTERVAL`).
const EVERY: std::time::Duration = std::time::Duration::from_secs(3);

impl OverviewView {
    /// Keep reading `thread`'s servers, or none's while nothing shows them.
    pub(super) fn read_servers(&mut self, thread: Option<ThreadKey>, cockpit: &Entity<Cockpit>, cx: &mut Context<Self>) {
        if self.reading.as_ref().map(|(reading, _)| *reading) == thread {
            return;
        }
        self.reading = thread.map(|thread| {
            let cockpit = cockpit.downgrade();
            let task = cx.spawn(async move |this, cx| loop {
                let Ok(answer) = cockpit.update(cx, |cockpit, _| cockpit.local_servers(thread)) else {
                    return;
                };
                // A Server from before the ask, or one out of reach, has none.
                let servers = ferrite_ui::answer::answered(answer, cx).await.unwrap_or_default();
                if this.update(cx, |view, cx| view.set_servers(thread, servers, cx)).is_err() {
                    return;
                }
                cx.background_executor().timer(EVERY).await;
            });
            (thread, task)
        });
    }

    pub(in crate::cockpit) fn set_servers(&mut self, thread: ThreadKey, servers: Vec<LocalServer>, cx: &mut Context<Self>) {
        if self.servers.get(&thread).map_or(servers.is_empty(), |held| *held == servers) {
            return;
        }
        self.servers.insert(thread, servers);
        cx.notify();
    }

    /// `servers` and no others: this computer's own are read no more, whose
    /// answer would come whenever its scan is done and take these away.
    #[cfg(test)]
    pub(in crate::cockpit) fn serve_only(&mut self, thread: ThreadKey, servers: Vec<LocalServer>, cx: &mut Context<Self>) {
        self.reading = Some((thread, gpui::Task::ready(())));
        self.set_servers(thread, servers, cx);
    }

    /// The Servers group: none while nothing listens.
    /// `elsewhere` is the other machine `thread` runs on, when it does.
    pub(in crate::cockpit) fn servers_section(
        &self,
        thread: ThreadKey,
        elsewhere: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let servers = self.servers.get(&thread).filter(|servers| !servers.is_empty())?;
        let rows = servers.iter().map(|server| {
            let under = match elsewhere {
                None => server.process.clone(),
                Some(machine) if server.process.is_empty() => format!("on {machine}"),
                Some(machine) => format!("{} on {machine}", server.process),
            };
            let row = group_row(
                SharedString::from(format!("panel-server-{}", server.port)),
                Some(Mark::Icon(icons::GLOBE, ferrite_ui::theme::TEXT_3)),
                format!("localhost:{}", server.port),
                under,
                cx,
            );
            if elsewhere.is_some() {
                return row;
            }
            let url = server.url();
            row.tip("Open in Browser").on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                cx.emit(OverviewEvent::OpenServer(thread, url.clone()));
            }))
        });
        Some(group("panel-servers", "Servers", Some(servers.len().to_string())).children(rows))
    }
}
