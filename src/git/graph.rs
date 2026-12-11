use std::collections::{HashMap, HashSet};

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
    pub from_lane: u16,
    pub to_lane: u16,
    pub color: u8,
    pub dashed: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct GraphSlice {
    start: u32,
    len: u16,
}

impl GraphSlice {
    fn range(self) -> std::ops::Range<usize> {
        let start = self.start as usize;
        start..start + self.len as usize
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct InlineInitials {
    buf: [u8; 8],
    len: u8,
}

impl InlineInitials {
    fn from_name(name: &str) -> Self {
        let mut out = Self::default();
        let mut parts = name.split_whitespace();
        let a = parts.next().and_then(|p| p.chars().next());
        let b = parts.next().and_then(|p| p.chars().next());
        match (a, b) {
            (Some(c1), Some(c2)) => {
                out.push_upper(c1);
                out.push_upper(c2);
            }
            (Some(c1), None) => out.push_upper(c1),
            _ => out.push_str("?"),
        }
        out
    }

    fn push_upper(&mut self, c: char) {
        for ch in c.to_uppercase() {
            let mut tmp = [0u8; 4];
            self.push_str(ch.encode_utf8(&mut tmp));
        }
    }

    fn push_str(&mut self, s: &str) {
        let cur = self.len as usize;
        if cur + s.len() <= self.buf.len() {
            self.buf[cur..cur + s.len()].copy_from_slice(s.as_bytes());
            self.len = (cur + s.len()) as u8;
        }
    }

    fn as_str(&self) -> &str {
        std::str::from_utf8(&self.buf[..self.len as usize]).unwrap_or("?")
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GraphRow {
    pub commit_idx: usize,
    pub node_lane: u16,
    pub node_color: u8,
    pub node_kind: GraphNodeKind,
    initials: InlineInitials,
    pub containing_ref: Option<u32>,
    pass_through: GraphSlice,
    top_links: GraphSlice,
    bottom_links: GraphSlice,
    pub time_bucket: Option<Box<str>>,
}

impl GraphRow {
    pub fn initials(&self) -> &str {
        self.initials.as_str()
    }
}

#[derive(Clone, Debug, Default)]
pub struct GraphLayout {
    pub rows: Vec<GraphRow>,
    pub max_lanes: usize,
    pass_through: Vec<(u16, u8, bool)>,
    top_links: Vec<LaneSegment>,
    bottom_links: Vec<LaneSegment>,
    refs_by_sha: HashMap<String, Vec<usize>>,
}

impl GraphLayout {
    pub fn pass_through(&self, row: &GraphRow) -> &[(u16, u8, bool)] {
        &self.pass_through[row.pass_through.range()]
    }

    pub fn top_links(&self, row: &GraphRow) -> &[LaneSegment] {
        &self.top_links[row.top_links.range()]
    }

    pub fn bottom_links(&self, row: &GraphRow) -> &[LaneSegment] {
        &self.bottom_links[row.bottom_links.range()]
    }

    pub fn ref_indices(&self, sha: &str) -> &[usize] {
        self.refs_by_sha.get(sha).map_or(&[], Vec::as_slice)
    }

    pub fn heap_bytes(&self) -> usize {
        self.rows.capacity() * std::mem::size_of::<GraphRow>()
            + self.rows.iter().map(|r| r.time_bucket.as_ref().map_or(0, |b| b.len())).sum::<usize>()
            + self.pass_through.capacity() * std::mem::size_of::<(u16, u8, bool)>()
            + self.top_links.capacity() * std::mem::size_of::<LaneSegment>()
            + self.bottom_links.capacity() * std::mem::size_of::<LaneSegment>()
            + self.refs_by_sha.capacity() * std::mem::size_of::<(String, Vec<usize>)>()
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

#[derive(Clone, Debug)]
struct ActiveLane<'a> {
    sha: &'a str,
    color: usize,
    since_row: usize,
    dashed: bool,
}

fn find_active_lane(active: &[Option<ActiveLane<'_>>], sha: &str) -> Option<(usize, usize)> {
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

fn alloc_free_lane(active: &mut Vec<Option<ActiveLane<'_>>>) -> usize {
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

    let mut stack = Vec::new();
    for (ref_idx, r) in branch_refs {
        let Some(&start_idx) = sha_to_idx.get(r.target_sha.as_str()) else {
            continue;
        };
        if out[start_idx].is_some() {
            continue;
        }
        out[start_idx] = Some(ref_idx);
        stack.push(start_idx);
        while let Some(idx) = stack.pop() {
            for p in &commits[idx].parents {
                if let Some(&p_idx) = sha_to_idx.get(p.as_str())
                    && out[p_idx].is_none()
                {
                    out[p_idx] = Some(ref_idx);
                    stack.push(p_idx);
                }
            }
        }
    }
    out
}

fn push_slice<T>(buf: &mut Vec<T>, items: impl IntoIterator<Item = T>) -> GraphSlice {
    let start = buf.len() as u32;
    buf.extend(items);
    let len = (buf.len() - start as usize) as u16;
    GraphSlice { start, len }
}

pub fn compute_graph(commits: &[Commit], refs: &[RefInfo], now_secs: i64) -> GraphLayout {
    let containing = compute_containing_refs(commits, refs);
    let mut active: Vec<Option<ActiveLane<'_>>> = Vec::new();
    let mut rows = Vec::with_capacity(commits.len());
    let mut all_pass_through: Vec<(u16, u8, bool)> = Vec::with_capacity(commits.len() * 2);
    let mut all_top_links: Vec<LaneSegment> = Vec::with_capacity(commits.len());
    let mut all_bottom_links: Vec<LaneSegment> = Vec::with_capacity(commits.len());
    let mut pass_scratch: Vec<(u16, u8, bool)> = Vec::new();
    let mut top_scratch: Vec<LaneSegment> = Vec::new();
    let mut bottom_scratch: Vec<LaneSegment> = Vec::new();
    let mut max_lanes = 1usize;
    let mut next_color = 1usize;
    let mut prev_bucket: Option<String> = None;

    for (commit_idx, c) in commits
        .iter()
        .enumerate()
        .filter(|(_, c)| !c.is_graph_attachment())
    {
        let matching = find_active_lane(&active, &c.sha);
        let (node_lane, node_color) = matching.unwrap_or_else(|| {
            let lane = alloc_free_lane(&mut active);
            let color = next_color;
            if lane != 0 || !rows.is_empty() {
                next_color = color % 7 + 1;
            }
            (lane, if lane == 0 { 0 } else { color })
        });

        pass_scratch.clear();
        top_scratch.clear();

        for (l, slot) in active.iter().enumerate() {
            if let Some(slot) = slot {
                if slot.sha == c.sha {
                    top_scratch.push(LaneSegment {
                        from_lane: l as u16,
                        to_lane: node_lane as u16,
                        color: slot.color as u8,
                        dashed: slot.dashed,
                    });
                } else {
                    pass_scratch.push((l as u16, slot.color as u8, slot.dashed));
                }
            }
        }

        // Stashes and linked WIP rows sit above their base without claiming a history lane.
        if rows.len() < commit_idx {
            let mut tracks = pass_scratch.clone();
            tracks.extend(top_scratch.iter().map(|seg| (seg.from_lane, seg.color, seg.dashed)));
            let mut free_lanes = (node_lane + 1..)
                .filter(|&lane| active.get(lane).is_none_or(Option::is_none));
            let mut color = node_color;
            let mut stash_lane = None;
            for (index, attachment) in commits.iter().enumerate().take(commit_idx).skip(rows.len()) {
                let stash = attachment.stash_index.is_some();
                let new_link = !stash || stash_lane.is_none();
                let (lane, lane_color) = if stash {
                    *stash_lane.get_or_insert_with(|| {
                        if matching.is_none() {
                            (node_lane, node_color)
                        } else {
                            color = color % 7 + 1;
                            (free_lanes.next().unwrap(), color)
                        }
                    })
                } else {
                    color = color % 7 + 1;
                    (free_lanes.next().unwrap(), color)
                };
                max_lanes = max_lanes.max(lane + 1);
                let dashed = lane != node_lane;
                let link = LaneSegment {
                    from_lane: lane as u16,
                    to_lane: lane as u16,
                    color: lane_color as u8,
                    dashed,
                };
                let pt_slice = push_slice(&mut all_pass_through, tracks.iter().copied());
                let bl_slice = push_slice(&mut all_bottom_links, new_link.then_some(link));
                rows.push(GraphRow {
                    commit_idx: index,
                    node_lane: lane as u16,
                    node_color: lane_color as u8,
                    node_kind: if stash { GraphNodeKind::Stash } else { GraphNodeKind::Wip },
                    initials: InlineInitials::default(),
                    containing_ref: None,
                    pass_through: pt_slice,
                    top_links: GraphSlice::default(),
                    bottom_links: bl_slice,
                    time_bucket: None,
                });
                if new_link {
                    tracks.push((lane as u16, lane_color as u8, dashed));
                    top_scratch.push(LaneSegment { to_lane: node_lane as u16, ..link });
                }
            }
        }

        // Clear slots terminating at this commit.
        for slot in &mut active {
            if slot.as_ref().is_some_and(|s| s.sha == c.sha) {
                *slot = None;
            }
        }

        bottom_scratch.clear();
        let mut seen_parents = HashSet::new();
        for (index, parent) in c.parents.iter().enumerate() {
            if c.parents.len() > 1 && !seen_parents.insert(parent.as_str()) {
                continue;
            }
            let dashed = index == 0 && c.is_wip;
            let (lane, color) = if index == 0 {
                active[node_lane] = Some(ActiveLane { sha: parent, color: node_color, since_row: commit_idx, dashed });
                (node_lane, node_color)
            } else if let Some(existing) = find_active_lane(&active, parent) {
                existing
            } else {
                let lane = alloc_free_lane(&mut active);
                let color = next_color;
                next_color = color % 7 + 1;
                active[lane] = Some(ActiveLane { sha: parent, color, since_row: commit_idx, dashed });
                (lane, color)
            };
            bottom_scratch.push(LaneSegment {
                from_lane: node_lane as u16,
                to_lane: lane as u16,
                color: color as u8,
                dashed,
            });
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
                let boxed = show.then(|| b.clone().into_boxed_str());
                prev_bucket = Some(b);
                boxed
            }
        };

        let pt_slice = push_slice(&mut all_pass_through, pass_scratch.iter().copied());
        let tl_slice = push_slice(&mut all_top_links, top_scratch.iter().copied());
        let bl_slice = push_slice(&mut all_bottom_links, bottom_scratch.iter().copied());

        rows.push(GraphRow {
            commit_idx,
            node_lane: node_lane as u16,
            node_color: node_color as u8,
            node_kind,
            initials: if node_kind == GraphNodeKind::Normal {
                InlineInitials::from_name(&c.author_name)
            } else {
                InlineInitials::default()
            },
            containing_ref: containing[commit_idx].map(|i| i as u32),
            pass_through: pt_slice,
            top_links: tl_slice,
            bottom_links: bl_slice,
            time_bucket,
        });
    }

    let mut refs_by_sha: HashMap<String, Vec<usize>> = HashMap::new();
    for (index, reference) in refs.iter().enumerate() {
        if let Some(indices) = refs_by_sha.get_mut(reference.target_sha.as_str()) {
            indices.push(index);
        } else {
            refs_by_sha.insert(reference.target_sha.clone(), vec![index]);
        }
    }
    GraphLayout {
        rows,
        max_lanes,
        pass_through: all_pass_through,
        top_links: all_top_links,
        bottom_links: all_bottom_links,
        refs_by_sha,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_commit(sha: &str, parents: &[&str], ts: i64) -> Commit {
        Commit {
            sha: sha.into(),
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
        let stub = after.bottom_links(first)[0];
        assert_eq!(
            after.pass_through(&after.rows[1]),
            &[(stub.to_lane, stub.color, false)]
        );
        assert_eq!(after.top_links(&after.rows[2]), &[stub]);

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
        assert_eq!(after.top_links(side_base).last(), Some(&side_link));
        assert_eq!(after.pass_through(side_stash).len(), 2);
        assert_eq!(
            after.pass_through(&after.rows[5]).last(),
            Some(&(side_stash.node_lane, side_stash.node_color, true))
        );

        let history: Vec<_> = after
            .rows
            .iter()
            .filter(|row| row.node_kind != GraphNodeKind::Stash)
            .collect();
        assert_eq!(history.len(), before.rows.len());
        for (idx, (got, expected)) in history.iter().zip(&before.rows).enumerate() {
            assert_eq!(got.node_lane, expected.node_lane);
            assert_eq!(got.node_color, expected.node_color);
            assert_eq!(got.node_kind, expected.node_kind);
            assert_eq!(got.initials(), expected.initials());
            assert_eq!(got.containing_ref, expected.containing_ref);
            assert_eq!(after.pass_through(got), before.pass_through(expected));
            assert_eq!(after.bottom_links(got), before.bottom_links(expected));
            let mut got_top = after.top_links(got).to_vec();
            if idx == 0 {
                got_top.clear();
            } else if idx == 2 {
                got_top.pop();
            }
            assert_eq!(got_top, before.top_links(expected));
        }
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
        for (i, seam) in layout.rows.windows(2).enumerate() {
            let lanes = |row: &GraphRow, lane: fn(&LaneSegment) -> u16, links: &[LaneSegment]| {
                layout.pass_through(row).iter().map(|(lane, _, _)| *lane)
                    .chain(links.iter().map(lane)).collect::<HashSet<_>>()
            };
            assert_eq!(
                lanes(&seam[0], |link| link.to_lane, layout.bottom_links(&seam[0])),
                lanes(&seam[1], |link| link.from_lane, layout.top_links(&seam[1])),
                "seam after row {i}"
            );
        }
        // Converging branch keeps straight vertical bottom_link and bends in parent's top_links
        assert!(
            layout.bottom_links(&layout.rows[2])
                .iter()
                .any(|s| s.from_lane == 1 && s.to_lane == 1)
                && layout.bottom_links(&layout.rows[2])
                    .iter()
                    .all(|s| s.from_lane == s.to_lane)
        );
        assert!(
            layout.top_links(&layout.rows[3])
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
            re_layout.bottom_links(&re_layout.rows[2])
                .iter()
                .all(|s| s.from_lane == 0 && s.to_lane == 0)
        );
        assert_eq!(re_layout.rows[3].node_lane, 1);
        assert!(
            re_layout.top_links(&re_layout.rows[3])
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
