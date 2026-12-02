use std::collections::{HashMap, HashSet, VecDeque};

use super::{Commit, RefInfo, RefKind};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GraphNodeKind {
    Normal,
    Merge,
    Wip,
    Stash,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LaneSegment {
    pub from_lane: usize,
    pub to_lane: usize,
    pub color: usize,
    pub dashed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GraphRow {
    pub commit_idx: usize,
    pub node_lane: usize,
    pub node_color: usize,
    pub node_kind: GraphNodeKind,
    pub initials: String,
    pub containing_ref: Option<usize>,
    pub pass_through: Vec<(usize, usize, bool)>,
    pub top_links: Vec<LaneSegment>,
    pub bottom_links: Vec<LaneSegment>,
    pub time_bucket: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct GraphLayout {
    pub rows: Vec<GraphRow>,
    pub max_lanes: usize,
    refs_by_sha: HashMap<String, Vec<usize>>,
}

impl GraphLayout {
    pub fn ref_indices(&self, sha: &str) -> &[usize] {
        self.refs_by_sha.get(sha).map_or(&[], Vec::as_slice)
    }

    pub fn ref_index_heap_bytes(&self) -> usize {
        self.refs_by_sha.capacity() * std::mem::size_of::<(String, Vec<usize>)>()
            + self.refs_by_sha.iter().map(|(sha, indices)| {
                sha.capacity() + indices.capacity() * std::mem::size_of::<usize>()
            }).sum::<usize>()
    }
}

pub fn relative_time_bucket(ts: i64, now_secs: i64) -> String {
    let diff = (now_secs - ts).max(0);
    let mins = diff / 60;
    let hours = diff / 3600;
    let days = diff / 86400;
    if mins < 60 {
        "just now".to_string()
    } else if hours < 24 {
        if hours == 1 {
            "an hour ago".to_string()
        } else {
            format!("{hours} hours ago")
        }
    } else if days == 1 {
        "yesterday".to_string()
    } else if days < 7 {
        format!("{days} days ago")
    } else if days < 14 {
        "a week ago".to_string()
    } else if days < 30 {
        format!("{} weeks ago", days / 7)
    } else if days < 60 {
        "a month ago".to_string()
    } else if days < 365 {
        format!("{} months ago", days / 30)
    } else if days < 730 {
        "a year ago".to_string()
    } else {
        format!("{} years ago", days / 365)
    }
}

pub fn author_initials(name: &str) -> String {
    let mut parts = name.split_whitespace().filter(|p| !p.is_empty());
    let a = parts.next().and_then(|p| p.chars().next());
    let b = parts.next().and_then(|p| p.chars().next());
    match (a, b) {
        (Some(c1), Some(c2)) => format!("{}{}", c1.to_uppercase(), c2.to_uppercase()),
        (Some(c1), None) => c1.to_uppercase().to_string(),
        _ => "?".to_string(),
    }
}

#[derive(Clone, Debug)]
struct ActiveLane {
    sha: String,
    color: usize,
    since_row: usize,
    dashed: bool,
}

fn find_active_lane(active: &[Option<ActiveLane>], sha: &str) -> Option<(usize, usize)> {
    active
        .iter()
        .enumerate()
        .filter_map(|(i, slot)| {
            slot.as_ref()
                .filter(|s| s.sha == sha)
                .map(|s| (s.since_row, i, s.color))
        })
        .min_by_key(|&(since, l, _)| (since, l))
        .map(|(_, l, col)| (l, col))
}

fn alloc_free_lane(active: &mut Vec<Option<ActiveLane>>) -> usize {
    if let Some(pos) = active.iter().position(|s| s.is_none()) {
        pos
    } else {
        active.push(None);
        active.len() - 1
    }
}

fn compute_containing_refs(commits: &[Commit], refs: &[RefInfo]) -> Vec<Option<usize>> {
    let mut out = vec![None; commits.len()];
    let sha_to_idx: HashMap<&str, usize> = commits
        .iter()
        .enumerate()
        .filter(|(_, c)| !c.is_wip && c.stash_index.is_none())
        .map(|(idx, c)| (c.sha.as_str(), idx))
        .collect();

    let mut branch_refs: Vec<(usize, &RefInfo)> = refs
        .iter()
        .enumerate()
        .filter(|(_, r)| matches!(r.kind, RefKind::LocalBranch | RefKind::RemoteBranch))
        .collect();
    branch_refs.sort_by_key(|(_, r)| match r.kind {
        RefKind::LocalBranch if r.is_head => 0,
        RefKind::LocalBranch => 1,
        RefKind::RemoteBranch => 2,
        _ => 3,
    });

    for (ref_idx, r) in branch_refs {
        let Some(&start_idx) = sha_to_idx.get(r.target_sha.as_str()) else {
            continue;
        };
        if out[start_idx].is_some() {
            continue;
        }
        out[start_idx] = Some(ref_idx);
        let mut queue = VecDeque::new();
        queue.push_back(start_idx);
        while let Some(idx) = queue.pop_front() {
            for p in &commits[idx].parents {
                if let Some(&p_idx) = sha_to_idx.get(p.as_str())
                    && out[p_idx].is_none()
                {
                    out[p_idx] = Some(ref_idx);
                    queue.push_back(p_idx);
                }
            }
        }
    }
    out
}

pub fn compute_graph(commits: &[Commit], refs: &[RefInfo], now_secs: i64) -> GraphLayout {
    let containing = compute_containing_refs(commits, refs);
    let mut active: Vec<Option<ActiveLane>> = Vec::new();
    let mut rows = Vec::with_capacity(commits.len());
    let mut max_lanes = 1usize;
    let mut next_color = 1usize;
    let mut prev_bucket: Option<String> = None;

    for (commit_idx, c) in commits
        .iter()
        .enumerate()
        .filter(|(_, c)| c.stash_index.is_none())
    {
        let matching: Vec<(usize, usize, usize)> = active
            .iter()
            .enumerate()
            .filter_map(|(l, slot)| {
                slot.as_ref()
                    .filter(|s| s.sha == c.sha)
                    .map(|s| (l, s.color, s.since_row))
            })
            .collect();

        let (node_lane, node_color) =
            if let Some(&(l, col, _)) = matching.iter().min_by_key(|&&(l, _, since)| (since, l)) {
                (l, col)
            } else {
                let l = alloc_free_lane(&mut active);
                let col = if l == 0 && rows.is_empty() {
                    0 // cyan for primary top lane
                } else {
                    let c_idx = next_color;
                    next_color = (next_color % 7) + 1;
                    if l == 0 { 0 } else { c_idx }
                };
                (l, col)
            };

        let mut pass_through = Vec::new();
        let mut top_links = Vec::new();

        for (l, slot) in active.iter().enumerate() {
            if let Some(slot) = slot {
                if slot.sha == c.sha {
                    top_links.push(LaneSegment {
                        from_lane: l,
                        to_lane: node_lane,
                        color: slot.color,
                        dashed: slot.dashed,
                    });
                } else {
                    pass_through.push((l, slot.color, slot.dashed));
                }
            }
        }

        // The loader places stashes immediately above their base commit.
        // Insert them once that commit has a lane, without touching lane allocation.
        if rows.len() < commit_idx {
            let mut tracks = pass_through.clone();
            tracks.extend(
                top_links
                    .iter()
                    .map(|seg| (seg.from_lane, seg.color, seg.dashed)),
            );
            let (stash_lane, stash_color) = if matching.is_empty() {
                (node_lane, node_color)
            } else {
                let lane = (node_lane + 1..active.len())
                    .find(|&lane| active[lane].is_none())
                    .unwrap_or(active.len());
                (lane, node_color % 7 + 1)
            };
            max_lanes = max_lanes.max(stash_lane + 1);
            let dashed = stash_lane != node_lane;
            let stash_link = LaneSegment {
                from_lane: stash_lane,
                to_lane: stash_lane,
                color: stash_color,
                dashed,
            };
            let mut first_link = Some(stash_link);
            for stash_idx in rows.len()..commit_idx {
                let bottom_link = first_link.take();
                rows.push(GraphRow {
                    commit_idx: stash_idx,
                    node_lane: stash_lane,
                    node_color: stash_color,
                    node_kind: GraphNodeKind::Stash,
                    initials: String::new(),
                    containing_ref: None,
                    pass_through: tracks.clone(),
                    top_links: Vec::new(),
                    bottom_links: bottom_link.into_iter().collect(),
                    time_bucket: None,
                });
                if bottom_link.is_some() {
                    tracks.push((stash_lane, stash_color, dashed));
                }
            }
            top_links.push(LaneSegment {
                to_lane: node_lane,
                ..stash_link
            });
        }

        // Clear slots terminating at this commit.
        for slot in &mut active {
            if slot.as_ref().is_some_and(|s| s.sha == c.sha) {
                *slot = None;
            }
        }

        let mut bottom_links = Vec::new();
        let mut seen_parents = HashSet::new();
        for (p_idx, parent_sha) in c.parents.iter().enumerate() {
            if !seen_parents.insert(parent_sha.as_str()) {
                continue;
            }
            if p_idx == 0 {
                if node_lane >= active.len() {
                    active.resize(node_lane + 1, None);
                }
                active[node_lane] = Some(ActiveLane {
                    sha: parent_sha.clone(),
                    color: node_color,
                    since_row: commit_idx,
                    dashed: c.is_wip,
                });
                bottom_links.push(LaneSegment {
                    from_lane: node_lane,
                    to_lane: node_lane,
                    color: node_color,
                    dashed: c.is_wip,
                });
            } else if let Some((existing_lane, existing_col)) =
                find_active_lane(&active, parent_sha)
            {
                bottom_links.push(LaneSegment {
                    from_lane: node_lane,
                    to_lane: existing_lane,
                    color: existing_col,
                    dashed: false,
                });
            } else {
                let branch_lane = alloc_free_lane(&mut active);
                let branch_col = next_color;
                next_color = (next_color % 7) + 1;
                active[branch_lane] = Some(ActiveLane {
                    sha: parent_sha.clone(),
                    color: branch_col,
                    since_row: commit_idx,
                    dashed: false,
                });
                bottom_links.push(LaneSegment {
                    from_lane: node_lane,
                    to_lane: branch_lane,
                    color: branch_col,
                    dashed: false,
                });
            }
        }

        while active.last().is_some_and(|s| s.is_none()) {
            active.pop();
        }
        max_lanes = max_lanes.max(active.len()).max(node_lane + 1);

        let node_kind = if c.is_wip {
            GraphNodeKind::Wip
        } else if c.parents.len() > 1 {
            GraphNodeKind::Merge
        } else {
            GraphNodeKind::Normal
        };

        let time_bucket = if c.is_wip || c.timestamp <= 0 {
            None
        } else {
            let b = relative_time_bucket(c.timestamp, now_secs);
            if prev_bucket.as_deref() == Some(b.as_str()) {
                None
            } else {
                let show = prev_bucket.is_some();
                prev_bucket = Some(b.clone());
                if show { Some(b) } else { None }
            }
        };

        rows.push(GraphRow {
            commit_idx,
            node_lane,
            node_color,
            node_kind,
            initials: if node_kind == GraphNodeKind::Normal {
                author_initials(&c.author_name)
            } else {
                String::new()
            },
            containing_ref: containing[commit_idx],
            pass_through,
            top_links,
            bottom_links,
            time_bucket,
        });
    }

    let mut refs_by_sha: HashMap<String, Vec<usize>> = HashMap::new();
    for (index, reference) in refs.iter().enumerate() {
        refs_by_sha.entry(reference.target_sha.clone()).or_default().push(index);
    }
    GraphLayout { rows, max_lanes, refs_by_sha }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_commit(sha: &str, parents: &[&str], ts: i64) -> Commit {
        Commit {
            sha: sha.into(),
            short_sha: sha.chars().take(6).collect(),
            parents: parents.iter().map(|s| (*s).into()).collect(),
            author_name: "Mira Vale".into(),
            author_email: "mira@papertrail.example".into(),
            timestamp: ts,
            subject: format!("commit {sha}"),
            body: String::new(),
            is_wip: false,
            stash_index: None,
        }
    }

    #[test]
    fn stashes_fork_from_occupied_base_lanes_without_changing_history_layout() {
        let now = 1_700_000_000;
        let mut commits = vec![
            mk_commit("merge", &["main", "side"], now),
            mk_commit("main", &["base"], now - 60),
            mk_commit("side", &["base"], now - 120),
            mk_commit("base", &[], now - 86_400),
        ];
        let before = compute_graph(&commits, &[], now);
        for (row, base, index) in [
            (0, "merge", 0),
            (1, "merge", 1),
            (4, "side", 2),
            (5, "side", 3),
        ] {
            let mut stash = mk_commit(&format!("stash-{index}"), &[base], now);
            stash.stash_index = Some(index);
            commits.insert(row, stash);
        }

        let after = compute_graph(&commits, &[], now);
        assert_eq!(after.max_lanes, before.max_lanes + 1);
        for stash in &after.rows[..2] {
            let base = &after.rows[2];
            assert_eq!(stash.node_kind, GraphNodeKind::Stash);
            assert_eq!(
                (stash.node_lane, stash.node_color),
                (base.node_lane, base.node_color)
            );
        }
        let first = &after.rows[0];
        let stub = first.bottom_links[0];
        assert_eq!(
            after.rows[1].pass_through,
            vec![(stub.to_lane, stub.color, false)]
        );
        assert_eq!(after.rows[2].top_links, vec![stub]);

        let side_stash = &after.rows[4];
        let side_base = &after.rows[6];
        assert_eq!(side_stash.node_kind, GraphNodeKind::Stash);
        assert_eq!(side_stash.node_lane, side_base.node_lane + 1);
        assert_ne!(side_stash.node_color, side_base.node_color);
        let side_link = LaneSegment {
            from_lane: side_stash.node_lane,
            to_lane: side_base.node_lane,
            color: side_stash.node_color,
            dashed: true,
        };
        assert_eq!(side_base.top_links.last(), Some(&side_link));
        assert_eq!(side_stash.pass_through.len(), 2);
        assert_eq!(
            after.rows[5].pass_through.last(),
            Some(&(side_stash.node_lane, side_stash.node_color, true))
        );

        let mut history: Vec<_> = after
            .rows
            .into_iter()
            .filter(|row| row.node_kind != GraphNodeKind::Stash)
            .collect();
        history[0].top_links.clear();
        history[2].top_links.pop();
        for (idx, row) in history.iter_mut().enumerate() {
            row.commit_idx = idx;
        }
        assert_eq!(history, before.rows);
    }

    #[test]
    fn graph_lanes_connect_across_branch_and_merge_seams() {
        let now = 1_700_000_000;
        // DAG:
        // c4 (merge c3, c2) -> c3 -> c1 -> c0
        //                   \-> c2 -/
        let commits = vec![
            mk_commit("c4", &["c3", "c2"], now - 60),
            mk_commit("c3", &["c1"], now - 86400 * 4),
            mk_commit("c2", &["c1"], now - 86400 * 4),
            mk_commit("c1", &["c0"], now - 86400 * 10),
            mk_commit("c0", &[], now - 86400 * 10),
        ];
        let layout = compute_graph(&commits, &[], now);
        assert_eq!(layout.rows.len(), 5);
        assert!(layout.max_lanes >= 2);
        // Seam invariant: every bottom port out of row i equals top ports entering row i+1
        for i in 0..layout.rows.len() - 1 {
            let mut out_lanes: Vec<usize> = layout.rows[i]
                .pass_through
                .iter()
                .map(|(l, _, _)| *l)
                .chain(layout.rows[i].bottom_links.iter().map(|s| s.to_lane))
                .collect();
            out_lanes.sort_unstable();
            out_lanes.dedup();

            let mut in_lanes: Vec<usize> = layout.rows[i + 1]
                .pass_through
                .iter()
                .map(|(l, _, _)| *l)
                .chain(layout.rows[i + 1].top_links.iter().map(|s| s.from_lane))
                .collect();
            in_lanes.sort_unstable();
            in_lanes.dedup();

            assert_eq!(out_lanes, in_lanes, "seam mismatch between row {i} and {}", i + 1);
        }
        // Converging branch keeps straight vertical bottom_link and bends in parent's top_links
        assert!(
            layout.rows[2]
                .bottom_links
                .iter()
                .any(|s| s.from_lane == 1 && s.to_lane == 1)
                && layout.rows[2]
                    .bottom_links
                    .iter()
                    .all(|s| s.from_lane == s.to_lane)
        );
        assert!(
            layout.rows[3]
                .top_links
                .iter()
                .any(|s| s.from_lane == 1 && s.to_lane == 0)
        );

        // GitKraken DAG ordering where merged lane reserves base commit earlier than main line
        let reordered = vec![
            mk_commit("m1", &["c3", "c2"], now - 60),
            mk_commit("c2", &["c1"], now - 86400 * 4),
            mk_commit("c3", &["c1"], now - 86400 * 4),
            mk_commit("c1", &["c0"], now - 86400 * 10),
            mk_commit("c0", &[], now - 86400 * 10),
        ];
        let re_layout = compute_graph(&reordered, &[], now);
        assert!(
            re_layout.rows[2]
                .bottom_links
                .iter()
                .all(|s| s.from_lane == 0 && s.to_lane == 0)
        );
        assert_eq!(re_layout.rows[3].node_lane, 1);
        assert!(
            re_layout.rows[3]
                .top_links
                .iter()
                .any(|s| s.from_lane == 0 && s.to_lane == 1)
        );
        // Time buckets mark transitions (c3 switches from just now to 4 days ago, c1 to a week ago)
        assert_eq!(layout.rows[0].time_bucket, None);
        assert_eq!(layout.rows[1].time_bucket.as_deref(), Some("4 days ago"));
        assert_eq!(layout.rows[2].time_bucket, None);
        assert_eq!(layout.rows[3].time_bucket.as_deref(), Some("a week ago"));
    }
}
