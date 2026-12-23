//! Who a Thread's Subagents are to each other: names, parents and order.

use super::*;

impl Activity {
    pub(super) fn resolve(&self, key: &AgentKey) -> AgentKey {
        #[cfg(test)]
        KEY_READS.set(KEY_READS.get() + 1);
        let mut key = key.clone();
        for _ in 0..=self.aliases.len() {
            let Some(next) = self.aliases.get(&key) else {
                break;
            };
            key = next.clone();
        }
        key
    }
    pub(super) fn resolve_subject(&self, subject: &Subject) -> Subject {
        match subject {
            Subject::Main => Subject::Main,
            Subject::Subagent(key) => Subject::Subagent(self.resolve(key)),
        }
    }

    pub(super) fn would_cycle(&self, key: &AgentKey, parent: Option<&Subject>) -> bool {
        let mut parent = parent.cloned();
        let mut visited = BTreeSet::new();
        while let Some(Subject::Subagent(candidate)) = parent {
            let candidate = self.resolve(&candidate);
            if &candidate == key || !visited.insert(candidate.clone()) {
                return true;
            }
            parent = self
                .agents
                .get(&candidate)
                .and_then(|agent| agent.info.parent.clone());
        }
        false
    }

    pub(super) fn belongs(&self, key: &AgentKey) -> bool {
        let mut parent = self
            .agents
            .get(key)
            .and_then(|agent| agent.info.parent.clone());
        for _ in 0..=self.agents.len() {
            match parent {
                Some(Subject::Main) => return true,
                Some(Subject::Subagent(ref candidate)) => {
                    parent = self
                        .agents
                        .get(&self.resolve(candidate))
                        .and_then(|agent| agent.info.parent.clone());
                }
                None => return false,
            }
        }
        false
    }

    /// Re-sort Main's subagents if what the order depends on moved since it
    /// was last settled — the tree, or an agent's working flag — and report
    /// whether the order changed. Most inputs move neither, so they cost a
    /// scan of the agents' working flags rather than a sort.
    pub(super) fn settle_order(&mut self) -> bool {
        let stale = std::mem::take(&mut self.tree_changed)
            || self
                .agents
                .values()
                .any(|agent| agent.sorted_working != agent.working());
        if !stale {
            debug_assert_eq!(self.order, self.sorted_order(), "order missed a change");
            return false;
        }
        for agent in self.agents.values_mut() {
            agent.sorted_working = agent.working();
        }
        let order = self.sorted_order();
        let changed = order != self.order;
        self.order = order;
        changed
    }

    pub(super) fn sorted_order(&self) -> Vec<AgentKey> {
        let mut keys: Vec<_> = self
            .agents
            .keys()
            .filter(|key| self.belongs(key))
            .cloned()
            .collect();
        keys.sort_by_key(|key| {
            let agent = &self.agents[key];
            (!agent.working(), agent.discovered)
        });
        keys
    }

    pub(super) fn alias(&mut self, from: &AgentKey, to: &AgentKey) -> ActivityUpdate {
        let from = self.resolve(from);
        let to = self.resolve(to);
        if from == to {
            return ActivityUpdate::default();
        }
        // An identity join cannot equate an ancestor with its own descendant.
        // Retain the last coherent tree when provider evidence is contradictory.
        if self.would_cycle(&from, Some(&Subject::Subagent(to.clone())))
            || self.would_cycle(&to, Some(&Subject::Subagent(from.clone())))
        {
            return ActivityUpdate {
                rejected: true,
                ..ActivityUpdate::default()
            };
        }
        self.tree_changed = true;
        let mut update = ActivityUpdate::default();
        if let Some(mut source) = self.agents.remove(&from) {
            if let Some(target) = self.agents.get_mut(&to) {
                target.discovered = target.discovered.min(source.discovered);
                let source_is_newer = source.last_heard > target.last_heard;
                let (newer, older) = if source_is_newer {
                    (&source.state, &target.state)
                } else {
                    (&target.state, &source.state)
                };
                let mut runtime = RuntimeState::capture(newer);
                runtime.transcript.join(older.transcript.runtime());
                let turn_state = Some(runtime.transcript.turn_state());
                let calls = [&target.state, &source.state].map(|state| state.transcript.calls());
                for record in &mut source.state.records {
                    record.spare(&calls[0], |at| target.state.turn_state_at(at), self.sequence);
                }
                for record in &mut target.state.records {
                    record.spare(&calls[1], |at| source.state.turn_state_at(at), self.sequence);
                }
                target.ran = if source_is_newer {
                    source.ran.or(target.ran)
                } else {
                    target.ran.or(source.ran)
                };
                target.last_heard = target.last_heard.max(source.last_heard);
                target.state.retained |= source.state.retained;
                target.state.rehydrated |= source.state.rehydrated;
                target.state.truncated |= source.state.truncated;
                target.state.start = target.state.start.take().or(source.state.start.take());
                target.state.gone.join(source.state.gone);
                target.state.hidden &= source.state.hidden;
                target.state.stale = true;
                if target.state.coverage == TranscriptCoverage::Unavailable {
                    target.state.coverage = source.state.coverage;
                }
                for delivery in source.state.seen.iter() {
                    let most = self.limits.dedup_ids_per_subject;
                    target.state.seen.insert(delivery, most);
                }
                if target.info.name.is_none() {
                    target.info.name = source.info.name;
                }
                if target.info.description.is_none() {
                    target.info.description = source.info.description;
                }
                if target.info.kind.is_none() {
                    target.info.kind = source.info.kind;
                }
                if target.info.parent.is_none() {
                    target.info.parent = source.info.parent;
                }
                target.state.records.append(&mut source.state.records);
                let mut records: Vec<_> = target.state.records.drain(..).collect();
                records.sort_by_key(|record| record.sequence);
                target.state.records = records.into();
                target.state.bytes = target.state.records.iter().map(|record| record.bytes).sum();
                let join = self.sequence;
                let joined = Input::Joined { turn_state, join };
                target.state.record(joined, self.sequence, None);
                target.state.trim(self.limits);
                let blocks = target.state.rebuild(self.limits);
                for (id, timing) in source.state.timings {
                    if source_is_newer || !target.state.timings.contains_key(&id) {
                        target.state.timings.insert(id, timing);
                    }
                }
                // Keep timings from both provisional observations while choosing
                // the latest provider runtime state, independent of key ordering.
                let timings = std::mem::take(&mut target.state.timings);
                runtime.restore(&mut target.state);
                target.state.timings = timings;
                update.blocks.push((Subject::Subagent(to.clone()), blocks));
            } else {
                source.info.key = to.clone();
                self.agents.insert(to.clone(), source);
            }
        }
        self.aliases.insert(from.clone(), to.clone());
        let mut joined = self.aliased_by.remove(&from).unwrap_or_default();
        joined.push(from.clone());
        self.aliased_by
            .entry(to.clone())
            .or_default()
            .append(&mut joined);
        for agent in self.agents.values_mut() {
            if agent.info.parent.as_ref() == Some(&Subject::Subagent(from.clone())) {
                agent.info.parent = Some(Subject::Subagent(to.clone()));
            }
        }
        for pending in &mut self.pending {
            if pending.subject.as_ref() == Some(&Subject::Subagent(from.clone())) {
                pending.subject = Some(Subject::Subagent(to.clone()));
            }
        }
        self.refresh_waiting(&Subject::Subagent(to.clone()));
        update.changed.push(Subject::Subagent(to.clone()));
        update.redirects.push((from, to));
        update.attention_changed = true;
        update
    }
}
