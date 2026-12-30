//! Place the original front/back faces in the same coordinate system as
//! their knobs, jacks and ropes. Only the order and section bars are new.
use super::*;

pub(super) const HEAD: f32 = 76.0;
pub(super) const SECTION: f32 = 28.0;
const GAP: f32 = 7.0;
const BOUNDARY: f32 = 14.0;
/// Below this width, put a second, readable model across the input.
const NARROW_MODEL: f32 = 480.0;

#[derive(Default)]
pub(super) struct Placement {
    pub instruments: Vec<(usize, Rect)>,
    pub stacks: Vec<Stack>,
    pub overviews: Vec<(usize, Rect)>,
    pub shared: Option<Rect>,
    pub master: Option<Rect>,
    pub multiple_keys: bool,
    pub song: Option<usize>,
}

pub(super) struct Stack {
    pub instrument: usize,
    pub section: Option<usize>,
    pub members: Vec<usize>,
    pub rect: Rect,
}

impl Stack {
    pub fn header(&self) -> Rect {
        Rect::from_min_size(self.rect.min, Vec2::new(self.rect.width(), SECTION))
    }
}

fn area(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect::from_min_size(Pos2::new(x, y), Vec2::new(w, h))
}

fn stack_faces(rects: &mut [Rect], units: &[usize], bounds: Rect, extra: &[f32]) {
    let reserved: f32 = units.iter().map(|&u| extra[u]).sum();
    let base = (bounds.height() + GAP - reserved) / units.len().max(1) as f32 - GAP;
    let mut y = bounds.top();
    for &unit in units {
        let h = base + extra[unit];
        rects[unit] = area(bounds.left(), y, bounds.width(), h);
        y += h + GAP;
    }
}

impl DemoApp {
    /// Named stacks take the user's order. Remaining units retain the
    /// existing auto/hand-arranged stack layout within each signal path.
    fn instrument_stacks(&self, index: usize, inst: &Instrument) -> Vec<Stack> {
        let mut stacks = Vec::new();
        let mut free = inst.units.clone();
        let mut add = |section, members: Vec<usize>| {
            stacks.push(Stack { instrument: index, section, members, rect: Rect::NOTHING });
        };
        for (i, section) in inst.layout.groups.iter().enumerate() {
            let members: Vec<_> = section
                .nodes
                .iter()
                .filter_map(|&node| inst.units.iter().copied().find(|&j| self.units[j].node_id == node))
                .collect();
            free.retain(|i| !members.contains(i));
            add(Some(i), members);
        }
        let rigs: BTreeSet<_> = free.iter().map(|&i| self.units[i].rig).collect();
        for r in rigs {
            let (cols, joint) = self.arranged_columns(r, true);
            for mut col in cols.into_iter().chain([joint]) {
                col.retain(|i| free.contains(i));
                if !col.is_empty() {
                    add(None, col);
                }
            }
        }
        stacks
    }

    pub(in crate::ui) fn layout_workspace(&mut self, rect: Rect) {
        let mut rack = self.workspace();
        let song = self.setlist.active.map(|p| p.song);
        let mut layout = Placement { song, ..Default::default() };
        let ch = RackChrome { top: 39.0, hint: 29.0, gap: GAP, ..RackChrome::TIGHT };
        self.rack_chrome = ch;
        self.rack_flat = false;
        self.drop_ghost = None;
        self.unit_rects.resize(self.units.len(), Rect::NOTHING);
        self.unit_rects.fill(Rect::NOTHING);
        let mut stacks: Vec<_> =
            rack.instruments.iter().enumerate().map(|(i, inst)| self.instrument_stacks(i, inst)).collect();
        let back = self.side == Side::Back;
        let mut covered = HashSet::new();
        let mut keys = Vec::new();
        let mut masters = Vec::new();
        let master_chain = self.master_chain();
        rack.shared.retain(|i| !master_chain.contains(i));
        let included = |r| {
            self.setlist.current().is_none_or(|(s, _, _)| s.uses_rig(r))
                || rack.shared.iter().any(|&i| self.units[i].rig == r)
        };
        for (i, u) in self.units.iter().enumerate().filter(|(_, u)| included(u.rig)) {
            match u.node_kind {
                UnitKind::Keys => keys.push(i),
                UnitKind::Master => masters.push(i),
                _ => {}
            }
        }
        // Backing-only songs still need an output meter and master controls.
        if masters.is_empty() {
            masters.extend(self.units.iter().position(|u| matches!(u.node_kind, UnitKind::Master)));
        }
        layout.multiple_keys = keys.len() > 1;
        // A single Keys face stays on the left as in the original rack.
        // On the back expose every actual endpoint, including the individual
        // MasterOut jacks. Their volume/warmth parameters are engine-global.
        let left_keys = keys.len() == 1;
        let show_sources = back || self.workspace_ui.inputs;
        if !left_keys && show_sources {
            for (inst, columns) in rack.instruments.iter().zip(&mut stacks) {
                if inst.layout.folded {
                    continue;
                }
                for stack in columns {
                    if stack.section.is_some_and(|s| inst.layout.groups[s].folded) {
                        continue;
                    }
                    let mut inputs = Vec::new();
                    for &key in &keys {
                        if !covered.contains(&key)
                            && stack.members.iter().any(|&i| {
                                self.units[i].rig == self.units[key].rig
                                    && inst.layout.sources.contains(&self.units[i].node_id)
                            })
                        {
                            inputs.push(key);
                            covered.insert(key);
                        }
                    }
                    stack.members.splice(0..0, inputs);
                }
            }
        }
        if !back {
            masters.truncate(1);
        }
        masters.extend(master_chain);
        let edge = ch.pad + ch.rail;
        let span = (rect.width() - 2.0 * (ch.margin + edge)).clamp(340.0, 1940.0);
        // Long return cables need room to hang clear of the last row.
        let cable_space = if back { 30.0 } else { 0.0 };
        let height = (rect.height() - ch.top - ch.hint - 2.0 * ch.pad - cable_space).clamp(310.0, 850.0);
        let column = self
            .units
            .iter()
            .filter(|u| !matches!(u.node_kind, UnitKind::Master | UnitKind::Keys))
            .map(Unit::knob_row_min_width)
            .fold(170.0, f32::max);
        let master_width = (span * 0.168).clamp(188.0, 342.0);
        let input_width = if left_keys { (span * 0.205).clamp(201.0, 344.0) + GAP } else { 0.0 };
        let aux_width =
            if rack.shared.is_empty() { 0.0 } else { (span * 0.165).clamp(column, column.max(330.0)) + GAP };
        let output_width = if masters.is_empty() { 0.0 } else { master_width + GAP };
        let folded = |s: &Stack| {
            s.members.is_empty()
                || s.section.is_some_and(|idx| rack.instruments[s.instrument].layout.groups[idx].folded)
        };
        let count = |cols: &Vec<Stack>| cols.iter().filter(|s| !folded(s)).count().clamp(1, 2);
        let mut open = Vec::new();
        let mut y = ch.pad;
        for (i, inst) in rack.instruments.iter().enumerate() {
            if inst.layout.folded {
                let h = if span < 650.0 { HEAD } else { 34.0 };
                layout.instruments.push((i, area(edge, y, span, h)));
                y += h + GAP;
            } else {
                open.push(i);
            }
        }
        // Keep both instrument headers in view first. On narrower windows
        // effects and output continue below instead of squeezing the knobs.
        let main_need: f32 = open.iter().take(2).map(|&i| (count(&stacks[i]) as f32 * (column + GAP)).max(264.0)).sum();
        let side = !open.is_empty() && span >= input_width + main_need + aux_width + output_width + BOUNDARY;
        let input_side = left_keys && !open.is_empty() && (side || span > input_width + main_need);
        let left = edge + if input_side { input_width } else { 0.0 };
        let main = span - (left - edge) - if side { aux_width + output_width } else { 0.0 };
        let per_line = if main >= 535.0 { 2 } else { 1 };
        let top = y;
        let min_h = if back {
            112.0
        } else if height >= 475.0 {
            204.0
        } else {
            MIN_UNIT_H
        };
        let mut extra = vec![0.0; self.units.len()];
        for row in open.chunks(per_line) {
            let mut bottom = y;
            let total: usize = row.iter().map(|&i| count(&stacks[i])).sum();
            let block = (main - (row.len() - 1) as f32 * BOUNDARY) / row.len() as f32;
            let mut x = left;
            for &i in row {
                let w = if row.len() == 2 && total == 3 && main > 890.0 {
                    (main - BOUNDARY) * if count(&stacks[i]) == 1 { 0.38 } else { 0.62 }
                } else {
                    block
                };
                let head = if open.len() == 1 && y > ch.pad && w >= 680.0 && height < 600.0 { 42.0 } else { HEAD };
                layout.instruments.push((i, area(x, y, w, head)));
                let mut sy = y + head + GAP;
                let (closed, expanded): (Vec<_>, Vec<_>) = std::mem::take(&mut stacks[i]).into_iter().partition(folded);
                let capacity = ((w + GAP) / (column + GAP)).floor().max(1.0) as usize;
                let visible_columns = capacity.min(expanded.len());
                // Keep the user's stack order. When several narrow modules fit
                // side by side, show the current sound across the whole input.
                if !back && visible_columns > 1 && (w + GAP) / visible_columns as f32 - GAP < NARROW_MODEL {
                    let models = expanded.iter().flat_map(|s| s.members.iter().copied())
                        .filter(|&unit| self.showing_model(unit));
                    // A selected layer takes precedence within the live sounds.
                    // Switching patches should never leave an old model pinned.
                    let mut live = models.filter(|&unit| self.source_live(unit));
                    let picked = live.clone().find(|&unit| self.selected_unit == Some(self.units[unit].node_id));
                    if let Some(unit) = picked.or_else(|| live.next()) {
                        let overview_h = 38.0 + ((w - 24.0) * 0.32).min(height * 0.38);
                        layout.overviews.push((unit, area(x, sy, w, overview_h)));
                        sy += overview_h + GAP;
                    }
                }
                for mut s in closed {
                    s.rect = area(x, sy, w, SECTION);
                    layout.stacks.push(s);
                    sy += SECTION + GAP;
                }
                let mut remaining = expanded.into_iter().peekable();
                while remaining.peek().is_some() {
                    let chunk = remaining.by_ref().take(capacity).collect::<Vec<_>>();
                    let sw = (w + GAP) / chunk.len() as f32 - GAP;
                    let units = chunk.iter().map(|s| s.members.len()).max().unwrap_or(0);
                    let available = (ch.pad + height - sy - SECTION - GAP).max(0.0);
                    let face_h = if sw >= 268.0 && units == 2 && available >= 375.0 { min_h.min(184.0) } else { min_h };
                    // Allocate extra room only to the actual model face, not
                    // every EQ, effect and meter sharing the same stack.
                    let mut dense = false;
                    for &unit in chunk.iter().flat_map(|s| &s.members) {
                        if let Some(target) = self.model_face_height(unit, sw, height) {
                            extra[unit] = (target - face_h).max(0.0);
                            dense |= sw < NARROW_MODEL;
                        }
                    }
                    let natural = |s: &Stack| {
                        (face_h + GAP) * s.members.len() as f32 - GAP
                            + s.members.iter().map(|&u| extra[u]).sum::<f32>()
                    };
                    let tallest = chunk.iter().map(natural).fold(0.0_f32, f32::max);
                    let h = if dense || units == 0 { tallest } else { tallest.max(available.min(530.0)) };
                    for (n, mut s) in chunk.into_iter().enumerate() {
                        let sx = x + n as f32 * (sw + GAP);
                        let sh = if dense { natural(&s) } else { h };
                        s.rect = area(sx, sy, sw, SECTION + GAP + sh);
                        stack_faces(&mut self.unit_rects, &s.members, area(sx, sy + SECTION + GAP, sw, sh), &extra);
                        layout.stacks.push(s);
                    }
                    sy += SECTION + 2.0 * GAP + h;
                }
                bottom = bottom.max(sy - GAP);
                x += w + BOUNDARY;
            }
            y = bottom + BOUNDARY;
        }
        let side_y = if side || open.is_empty() { top } else { y };
        let mut end = (y - BOUNDARY).max(ch.pad);
        let side_h = if side && !open.is_empty() { (end - top).clamp(280.0, 700.0) } else { 340.0 };
        let other_keys = left_keys && !input_side;
        let below_count =
            usize::from(other_keys) + usize::from(!masters.is_empty()) + usize::from(!rack.shared.is_empty());
        let below = (span + GAP) / below_count.max(1) as f32 - GAP;
        let mut sx = if side { left + main + GAP } else { edge };
        if left_keys {
            let r = if input_side {
                area(edge, top, input_width - GAP, (end - top).max(340.0))
            } else {
                let r = area(sx, side_y, below, side_h);
                sx += below + GAP;
                r
            };
            self.unit_rects[keys[0]] = r;
            end = end.max(r.bottom());
        }
        for (is_master, members, width) in [(false, &rack.shared, aux_width - GAP), (true, &masters, master_width)] {
            if members.is_empty() {
                continue;
            }
            let w = if side { width } else { below };
            let header_h = if !is_master && !self.sends.is_empty() { HEAD } else { SECTION };
            let header = area(sx, side_y, w, header_h);
            if is_master {
                layout.master = Some(header);
            } else {
                layout.shared = Some(header);
            }
            let h = (side_h - header_h - GAP).max((min_h + GAP) * members.len() as f32 - GAP);
            let faces = area(sx, side_y + header_h + GAP, w, h);
            stack_faces(&mut self.unit_rects, members, faces, &extra);
            sx += w + GAP;
            end = end.max(faces.bottom());
        }

        self.rack_w = span + edge * 2.0;
        self.rack_h = end.max(ch.pad + 90.0) + ch.pad + cable_space;
        self.unit_h = min_h;
        self.workspace_ui.reset_pan |=
            self.prev_stage_view != StageView::Instruments || self.workspace_ui.layout.song != song;
        // Folding a group also takes its controls out of the keyboard
        // shortcut and patch-cord hit targets.
        if self
            .selected_unit
            .is_some_and(|node| !self.units.iter().enumerate().any(|(i, u)| u.node_id == node && self.visible(i)))
        {
            self.selected_unit = None;
        }
        if self.pending.as_ref().is_some_and(|p| !self.visible(p.unit)) {
            self.pending = None;
        }
        if self
            .selected
            .is_some_and(|id| !self.cables.iter().any(|c| c.id == id && self.visible(c.src) && self.visible(c.dst)))
        {
            self.selected = None;
        }
        self.workspace_ui.rack = rack;
        self.workspace_ui.layout = layout;
        self.layout_rack_view(rect, 1);
    }

    pub(in crate::ui) fn overview_at(&self, position: Pos2) -> Option<usize> {
        self.workspace_ui.layout.overviews.iter().find(|(_, r)| r.contains(position)).map(|&(unit, _)| unit)
    }

    pub(in crate::ui) fn workspace_control_at(&self, screen: Pos2) -> bool {
        let p = self.xf.inv(screen).to_pos2();
        let layout = &self.workspace_ui.layout;
        layout.instruments.iter().any(|(_, rect)| rect.contains(p))
            || layout.stacks.iter().any(|s| s.header().contains(p))
            || layout.shared.is_some_and(|r| r.contains(p))
            || layout.master.is_some_and(|r| r.contains(p))
    }

    pub(in crate::ui) fn drop_in_workspace(&mut self, unit: usize, at: Vec2) {
        let Some(stack) = self.workspace_ui.layout.stacks.iter().find(|s| s.rect.contains(at.to_pos2())) else {
            return;
        };
        let inst = &self.workspace_ui.rack.instruments[stack.instrument];
        if !inst.units.contains(&unit) {
            self.notify_patch("Move units within their instrument. Change inputs in Matrix.");
            return;
        }
        let id = self.units[unit].node_id;
        if inst.layout.groups.iter().position(|g| g.nodes.contains(&id)) == stack.section {
            return;
        }
        let action = Action::Assign(inst.source(), id, stack.section);
        if let Err(e) = self.workspace_action(&self.workspace(), action) {
            self.notify_patch(&e.to_string());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_model_face_grows_and_the_stack_still_fits() {
        let mut rects = [Rect::NOTHING; 4];
        let bounds = area(40.0, 100.0, 1100.0, 3.0 * 204.0 + 2.0 * GAP + 340.0);
        stack_faces(&mut rects, &[2, 0, 3], bounds, &[340.0, 0.0, 0.0, 0.0]);
        assert_eq!(rects[2].top(), bounds.top());
        assert_eq!(rects[2].height(), 204.0);
        assert_eq!(rects[0].top(), rects[2].bottom() + GAP);
        assert_eq!(rects[0].height(), 544.0);
        assert_eq!(rects[3].top(), rects[0].bottom() + GAP);
        assert_eq!(rects[3].height(), 204.0);
        assert_eq!(rects[3].bottom(), bounds.bottom());
        assert_eq!(rects[1], Rect::NOTHING);
    }
}
