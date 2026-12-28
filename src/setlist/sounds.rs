//! A song can offer several already loaded sounds on the same input.
//! The instrument label is for people. MIDI still follows the racks' existing
//! hardware bindings, including the session's port-name remapping.
use super::{Part, RigZone, Setlist, Song, MAX_RIGS};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SoundGroup {
    /// Display name of the keyboard or other hardware input.
    pub instrument: String,
    /// Two or more distinct, preloaded rack indices in display order.
    pub rigs: Vec<u8>,
    /// Absolute zero-based rack index, one of `rigs`.
    pub selected: u8,
}

impl SoundGroup {
    /// A part still decides if an instrument plays. The selected sound uses
    /// its own split when present, otherwise the first participating split.
    pub fn split_source<'a>(&self, part: &'a Part) -> Option<&'a super::PartRig> {
        let find = |r: &u8| part.rigs.iter().find(|p| p.rig == *r);
        find(&self.selected).or_else(|| self.rigs.iter().find_map(find))
    }

    /// A valid independent choice owns one input, shared by all its racks
    /// and none of the other groups. Matrix edits can change that at runtime.
    pub fn device(&self, groups: &[Self], device_of: impl Fn(u8) -> Option<u32>) -> Option<u32> {
        let device = device_of(self.selected)?;
        let listens = |&r: &u8| device_of(r) == Some(device);
        let shared = groups.iter().any(|g| g.instrument != self.instrument && g.rigs.iter().any(listens));
        (!shared && self.rigs.iter().all(listens)).then_some(device)
    }
}

/// Check the portable layout separately from the input device ids, which
/// can change when a keyboard is unplugged or a session moves machines.
pub(super) fn check_layout(groups: &[SoundGroup], exists: impl Fn(u8) -> bool) -> Result<(), String> {
    let mut used = [false; MAX_RIGS];
    for (i, group) in groups.iter().enumerate() {
        let name = group.instrument.trim();
        if name.is_empty() || groups[..i].iter().any(|g| g.instrument.trim().eq_ignore_ascii_case(name)) {
            return Err("Each sound group needs a distinct instrument name.".into());
        }
        if group.rigs.len() < 2 || !group.rigs.contains(&group.selected) {
            return Err(format!("{name} needs at least two sounds and a selected rack from that group."));
        }
        for &rig in &group.rigs {
            if rig as usize >= MAX_RIGS || !exists(rig) {
                return Err(format!("{name} refers to a missing rack (index {rig})."));
            }
            if std::mem::replace(&mut used[rig as usize], true) {
                return Err(format!("Rack {} occurs more than once in the sound choices.", rig + 1));
            }
        }
    }
    Ok(())
}

pub(crate) fn check_sound_groups(
    groups: &[SoundGroup],
    previous: &[SoundGroup],
    count: usize,
    device_of: impl Fn(u8) -> Option<u32>,
) -> Result<(), String> {
    check_layout(groups, |rig| (rig as usize) < count)?;
    // A disconnected or reconfigured input must not block other keyboards
    // or prevent removing a broken group. A new configuration passes [].
    for group in groups.iter().filter(|group| !previous.contains(group)) {
        if group.device(groups, &device_of).is_none() {
            return Err(format!("Assign all racks for {} to one distinct hardware input in Matrix.", group.instrument));
        }
    }
    Ok(())
}

impl Song {
    /// Sole projection from the saved part and song selection to live gates,
    /// shared by UI, MIDI foot switches and the headless engine.
    pub fn zones_for(&self, part: &Part) -> [RigZone; MAX_RIGS] {
        let mut zones = part.zones();
        for group in &self.sound_variants {
            let Some(source) = group.split_source(part) else { continue };
            if group.selected as usize >= MAX_RIGS {
                continue;
            }
            for &rig in &group.rigs {
                if let Some(zone) = zones.get_mut(rig as usize) {
                    zone.live = false;
                }
            }
            zones[group.selected as usize] = source.to_zone();
        }
        zones
    }

    pub fn uses_rig(&self, rig: u8) -> bool {
        self.parts.iter().any(|p| p.rigs.iter().any(|r| r.rig == rig))
            || self.sound_variants.iter().any(|group| group.rigs.contains(&rig))
    }

    /// Run before the ordinary part remap. A removed default must not
    /// accidentally silence the whole instrument. Keep its split on a
    /// surviving member if the part would otherwise lose its last one.
    pub(super) fn remap_sounds(&mut self, map: impl Fn(u8) -> Option<u8>) {
        remap_choices(&mut self.sound_variants, &mut self.parts, map);
    }
}

pub(super) fn remap_choices(groups: &mut Vec<SoundGroup>, parts: &mut [Part], map: impl Fn(u8) -> Option<u8>) {
    groups.retain_mut(|group| {
        let Some((selected, new_selected)) =
            std::iter::once(group.selected).chain(group.rigs.iter().copied()).find_map(|r| map(r).map(|new| (r, new)))
        else {
            return false;
        };
        for part in parts.iter_mut() {
            let member = |r| group.rigs.contains(&r);
            if !part.rigs.iter().any(|p| member(p.rig) && map(p.rig).is_some()) {
                if let Some(p) = part.rigs.iter_mut().find(|p| member(p.rig)) {
                    p.rig = selected;
                }
            }
        }
        let mut mapped = Vec::new();
        for r in group.rigs.iter().copied().filter_map(&map) {
            if !mapped.contains(&r) {
                mapped.push(r);
            }
        }
        group.rigs = mapped;
        group.selected = new_selected;
        group.rigs.len() >= 2
    });
}

impl Setlist {
    /// Validate a live action against the song that is still selected.
    /// Commit the returned choices only if the engine accepts the command.
    pub fn sound_choice(&self, song: usize, instrument: &str, rig: u8) -> Result<Vec<SoundGroup>, String> {
        let (s, part, _) = self.current().filter(|(_, _, pos)| pos.song == song).ok_or("Select that song first.")?;
        let mut groups = s.sound_variants.clone();
        let group = groups
            .iter_mut()
            .find(|g| g.instrument == instrument)
            .ok_or_else(|| format!("No sound choices for {instrument} in this song."))?;
        if group.split_source(part).is_none() {
            return Err(format!("{instrument} is off in this part."));
        }
        if !group.rigs.contains(&rig) {
            return Err(format!("That rack is not a sound choice for {instrument}."));
        }
        group.selected = rig;
        Ok(groups)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::setlist::PartRig;

    fn duo() -> Song {
        let mut song = Song::new(
            "Duo",
            vec![
                Part::new("Main", vec![PartRig { key_lo: 48, transpose: 12, ..PartRig::new(0) }, PartRig::new(1)]),
                Part::new("Solo", vec![PartRig { key_hi: 64, ..PartRig::new(2) }]),
                Part::new("Outro", vec![PartRig::new(0), PartRig { key_hi: 65, ..PartRig::new(2) }, PartRig::new(4)]),
            ],
        );
        song.sound_variants = vec![
            SoundGroup { instrument: "Upper".into(), rigs: vec![0, 2], selected: 2 },
            SoundGroup { instrument: "Lower".into(), rigs: vec![1, 3, 4], selected: 1 },
        ];
        song
    }

    #[test]
    fn sound_choices_follow_each_part_split_and_stay_local_to_the_song() {
        let mut list = Setlist { songs: vec![duo(), duo()], ..Default::default() };
        list.select(0, 0);
        let live =
            |s: &Setlist| s.active_zones().iter().enumerate().filter(|(_, z)| z.live).map(|(i, _)| i).collect::<Vec<_>>();
        assert_eq!(live(&list), [1, 2]);
        assert_eq!((list.active_zones()[2].key_lo, list.active_zones()[2].transpose), (48, 12));
        assert!(list.sound_choice(1, "Lower", 3).is_err());
        assert!(list.sound_choice(0, "Lower", 2).is_err());
        list.songs[0].sound_variants = list.sound_choice(0, "Lower", 3).unwrap();
        assert_eq!(live(&list), [2, 3]);
        assert_eq!(list.songs[1].sound_variants[1].selected, 1);
        list.select(0, 1);
        assert!(list.sound_choice(0, "Lower", 1).is_err());
        assert_eq!(live(&list), [2]);
        assert_eq!(list.active_zones()[2].key_hi, 64);
        list.select(0, 2);
        assert_eq!(live(&list), [2, 3]);
        assert_eq!(list.active_zones()[2].key_hi, 65);
        for (i, row) in list.show_parts().iter().enumerate() {
            list.active = list.pos_at(i);
            assert_eq!(row.zones, list.active_zones(), "each pedal target must match manual recall");
        }
        assert_eq!(list.songs_using_rig(3), [0, 1]);
    }

    #[test]
    fn sound_membership_rejects_missing_overlapping_and_mixed_inputs_before_mutation() {
        let groups = duo().sound_variants;
        let inputs = [Some(2), Some(7), Some(2), Some(7), Some(7)];
        let check = |g: &[SoundGroup]| check_sound_groups(g, &[], 5, |r| inputs[r as usize]);
        assert!(check(&groups).is_ok());
        assert!(check_sound_groups(&groups, &[], 5, |_| None).is_err());
        assert!(check_sound_groups(&groups, &[], 5, |_| Some(1)).is_err());
        for ids in [vec![2], vec![2, 2], vec![2, 3], vec![2, 255], vec![0, 1]] {
            let mut invalid = groups.clone();
            invalid[0].rigs = ids;
            assert!(check(&invalid).is_err());
        }
        let mut invalid = groups.clone();
        invalid[0].selected = 4;
        assert!(check(&invalid).is_err());
        let mut invalid = groups.clone();
        invalid[1].instrument = "upper".into();
        assert!(check(&invalid).is_err());
        let mut crossed = groups;
        crossed[0].rigs = vec![0, 3];
        crossed[0].selected = 0;
        crossed[1].rigs = vec![1, 2];
        assert!(check(&crossed).is_err());
    }

    #[test]
    fn sound_remap_survives_reorder_and_deleting_the_default_or_the_selected_rack() {
        let mut list = Setlist { songs: vec![duo()], ..Default::default() };
        list.select(0, 0);
        let swapped = list.remap(|r| Some(4 - r), Some);
        assert_eq!(swapped.songs[0].sound_variants[0].rigs, [4, 2]);
        assert_eq!(swapped.songs[0].sound_variants[1].selected, 3);
        assert!(swapped.active_zones()[3].live);
        let gone = list.remap(|r| (r != 0 && r != 1).then(|| r - 2), Some);
        assert_eq!(gone.songs[0].sound_variants, [SoundGroup { instrument: "Lower".into(), rigs: vec![1, 2], selected: 1 }]);
        assert_eq!(gone.active_zones()[0].transpose, 12);
        assert!(gone.active_zones()[0].live && gone.active_zones()[1].live);
        let selected_gone = list.remap(|r| (r != 2).then_some(r), Some);
        assert_eq!(selected_gone.songs[0].sound_variants.len(), 1);
        assert!(selected_gone.active_zones()[0].live);
        assert!(selected_gone.songs[0].parts[1].zones()[0].live);
    }
}
