//! The public workflow contract. The selector lists are part of the actual
//! input schemas served by tools/list. Each entry also documents the fields
//! used together and the payload of the otherwise untyped CallToolResult.
//! No app, plugin scan, audio backend or user configuration is needed.

use super::{json, McpServer, Value};

pub(super) const VERSION: &str = "1.1.0";
pub(super) const URI: &str = "kabelsalat://api";

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Both,
    Attached,
}

// Selector value, availability, required fields, optional/conditional fields,
// success payload and conditions. An empty selector denotes a direct call.
// The field names use the wire spelling, including type, macro and loop.
type Operation = (&'static str, Mode, &'static str, &'static str, &'static str);

#[rustfmt::skip]
fn operations(tool: &str) -> &'static [Operation] {
    use Mode::*;
    match tool {
        "inspect" => &[
            ("graph", Both, "", "", "Patch `nodes` and `edges` with IDs, ports and cable kinds."),
            ("status", Both, "", "", "Engine and transport snapshot with `sample_rate`, `audio_live`, `bpm` and `player`. Read `player.file_id` before controlling a loaded track."),
            ("engine_info", Both, "", "", "Render timings, `dsp_percent`, per-node `nodes`, `late_blocks`, `xruns` and `midi_input_latency_ms`."),
            ("rigs", Both, "", "", "Racks in `rigs` with the `active` index and MIDI device bindings."),
            ("channels", Attached, "", "filter", "Mixer `rows`, `filter` and `active_rig` with strip names, colours and plugins."),
            ("plugins", Both, "", "type category format query limit shelf", "Filtered `builtin`, `clap`, `vst3` and `lv2` entries with `counts` and `effect_categories`."),
            ("midi_fx", Both, "", "", "Available `builtin`, `clap` and `lv2` MIDI effects with identifiers for adding a strip."),
            ("plugin_details", Both, "", "query format node", "Catalog matches or details for a node. Live plugin parameters need the app."),
            ("params", Both, "node", "query module only_modified include_options limit", "Node, `params`, `total` and `main_controls`. Use the app for CLAP/VST3 internals."),
            ("sessions", Both, "", "", "Library `folder` and saved `sessions`."),
            ("songs", Both, "", "query group filter", "Library `songs` and `groups`, or the exact song named in `query`."),
            ("song_checks", Attached, "", "", "Readiness report for the working set."),
            ("instruments", Attached, "", "", "Input groups and sounds in `instruments`, `shared` units, `presets` and `master` status."),
            ("rig_presets", Both, "", "", "Saved single-rack `presets`."),
            ("fx_chains", Both, "", "", "Saved `chains` with their unit lists."),
            ("sends", Both, "", "", "Aux `buses`, `sends` and `max_buses`."),
            ("output_routes", Both, "", "", "Stage `sources`, `output_channels` and `max_assignments`."),
            ("strip_knobs", Attached, "", "node", "Mixer `strips` with the knob, current value and available choices."),
            ("matrix", Both, "", "", "MIDI `sources`, `midi_inputs`, `midi_input_names`, `sinks` and routing rules."),
            ("cc_maps", Both, "", "node source", "Matching controller bindings in `cc_maps`."),
            ("instrument_profiles", Both, "", "", "Hardware `profiles` and current `devices`."),
            ("setlist", Both, "", "", "Setlist `songs` with parts, `active` selection, `show_controls` and `instances`."),
            ("show_controls", Both, "", "", "Action bindings in `actions` and program-change devices in `song_of_program`."),
            ("keyboard", Both, "", "", "Keyboard mode and rack instrument types."),
            ("macros", Attached, "", "", "Performance macros and targets."),
            ("audio_outputs", Attached, "", "", "Playback `outputs`, `current` device, `selected` preference and `active_backend`."),
            ("audio_devices", Both, "", "", "Audio `devices` with names, channel counts and default flags."),
            ("midi_clock", Attached, "", "", "MIDI clock ports and synchronisation settings."),
            ("plugin_folders", Both, "", "", "Folders by format with `custom`, `env` and `standard` paths."),
            ("config", Both, "", "", "Current preferences, library locations and Show defaults."),
        ],
        "patch" => &[
            ("add_node", Both, "kind", "dsp plugin_id cid uri device channels rig semis name", "New node `id`, `name` and automatic `cables`. Supply the identifier for the selected kind."),
            ("remove_node", Both, "node", "", "Removed node ID in `removed`."),
            ("duplicate_node", Both, "node", "rig name", "Copy `node`, original `source`, `rig` index and new `cables`."),
            ("rename_node", Both, "node name", "", "Node and updated name, as confirmation text in the app."),
            ("rename_strip", Both, "node name", "", "Alias for rename_node. Returns the same node and name."),
            ("set_bypass", Both, "node", "bypass", "Node and bypass state."),
            ("connect", Both, "from_node to_node", "from_port to_port kind", "Edge `id` and endpoint ports `from` and `to`."),
            ("disconnect", Both, "edge", "", "Removed edge ID in `disconnected`."),
            ("add_insert", Attached, "kind", "source dsp uri plugin_id cid name", "Confirmation text with the inserted effect and strip routing. Omit source for Master."),
            ("remove_insert", Attached, "fx", "source", "Removal confirmation for the selected insert."),
            ("save_fx_chain", Attached, "name", "rig source", "Saved insert chain details."),
            ("insert_fx_chain", Attached, "name", "rig source", "Loaded chain and inserted units."),
            ("set_param", Both, "node", "param name module value normalized text target", "Resolved parameter and applied value. Choose param or name, then value, normalized or text. CLAP/VST3 internals need the app."),
            ("reset_params", Both, "node", "module query target", "Reset count and affected parameters. CLAP/VST3 internals need the app."),
            ("randomize_params", Both, "node", "amount seed", "Changed parameter count and values."),
            ("set_audio_in", Both, "node", "device channels gain monitor", "Updated audio input and monitoring settings."),
            ("set_plugin_favorite", Both, "plugin favorite", "", "Plugin identifier, name and favourite flag."),
            ("flip_rack", Attached, "", "", "Confirmation text after switching the rack face."),
        ],
        "manage_racks" => &[
            ("add", Both, "", "name plugin_id cid", "Updated rack list and active index. Creating with plugin_id or cid needs the app."),
            ("clone", Both, "", "rig name", "Racks and active copy index."),
            ("rename", Both, "rig name", "", "Rack index and new name."),
            ("delete", Both, "rig confirm", "", "Remaining racks and active index. Requires confirm=true."),
            ("select", Both, "rig", "only", "Selected rack and focus mode."),
            ("save_preset", Both, "name", "rig", "Saved preset name, rack and path."),
            ("load_preset", Both, "name", "rig", "Loaded preset and destination rack."),
            ("load_rigs", Both, "rigs", "active", "Rack count in `loaded`, `active` index and graph counts in `nodes` and `edges`."),
            ("set_groups", Attached, "source", "name folded groups", "Instrument layout with the updated subgroups."),
            ("set_variants", Attached, "source alternatives", "rig", "Preloaded choices and selected rack."),
            ("select_sound", Attached, "source rig", "", "Instrument layout with the new sound selected."),
            ("save_group", Attached, "source name", "subgroup confirm", "Instrument layout after saving. Use confirm=true to replace a preset."),
            ("load_group", Attached, "name", "", "Instrument layout after loading the saved group."),
        ],
        "manage_session" => &[
            ("save", Both, "name", "collect_backings", "Saved session name and path."),
            ("load", Both, "name", "", "Loaded session and rack information."),
            ("load_template", Both, "name", "", "Loaded template and graph summary. Demo templates need the app."),
            ("undo", Attached, "", "", "Outcome of reverting the last edit or job."),
            ("redo", Attached, "", "", "Outcome of reapplying the reverted edit or job."),
            ("set_rack_locked", Attached, "locked", "", "Updated rack edit lock state."),
        ],
        "mix" => &[
            ("set_rig_mix", Both, "rig", "vol pan mute solo", "Rack index and mix settings."),
            ("set_strip_mix", Both, "node", "pan mute solo", "Strip node and mix settings."),
            ("add_bus", Both, "", "name rig", "Created `bus`, `name`, `rig` and `cables`."),
            ("remove_bus", Both, "bus", "", "Removed bus ID."),
            ("set_send", Both, "bus", "rig node level pre", "Bus, source, send level and pre-fader flag. Supply exactly one of rig and node."),
            ("set_output_route", Both, "", "source rig bus output mono level_db pan", "Stage route and plays_on destination. Identify one source by source, rig or bus."),
            ("set_system_audio", Both, "gain", "", "System capture gain."),
            ("set_master_mute", Both, "muted", "", "Master mute state in `master_mute`."),
            ("set_strip_color", Attached, "node color", "", "Updated strip colour."),
            ("move_strip", Attached, "node to", "", "Reordered strip position."),
            ("collapse_strip", Attached, "node", "collapsed", "Strip collapse state."),
            ("set_strip_knob", Attached, "node knob", "", "Quick knob assignment for the strip."),
        ],
        "route_midi" => &[
            ("set_cell", Both, "node source on", "", "Source, destination node and routing state."),
            ("set_rule", Both, "node source", "channel transpose key_lo key_hi vel_lo vel_hi enabled", "Edited matrix destination and source."),
            ("set_rig_source", Both, "node", "keyboard hardware", "Keyboard and hardware source flags."),
            ("set_rack_input", Attached, "rig device", "", "New MIDI input for the rack and its active routes."),
            ("set_rig_device", Both, "node", "device", "Voice node and device filter. Named live ports need the app."),
            ("set_cc_map", Both, "node source cc", "param target knob mix min max in_min in_max toggle", "Resolved target and updated CC map. Macro and live plugin targets need the app."),
            ("clear_cc_map", Both, "node source", "cc target knob mix", "Remaining CC mappings."),
            ("learn_cc", Attached, "", "node source param target knob mix cancel", "MIDI learn state for the requested control or cancellation."),
            ("set_device_instrument", Both, "device profile", "", "Device profile and bound controls. Use a numeric device index headlessly."),
            ("set_input_name", Both, "", "port device name", "Stable `port_key`, `custom_name` and effective display `name`. Supply port or, in the app, device."),
        ],
        "manage_setlist" => &[
            ("edit_song_group", Both, "group", "", "Updated song group listing."),
            ("build_song", Both, "spec", "replace check_only", "Resolved song and `written` flag. With `check_only=true` the package stays untouched."),
            ("save_song", Attached, "song", "name replace", "Saved song `name` and `path`."),
            ("open_song", Attached, "name", "", "New working set containing the opened song."),
            ("add_song", Attached, "name", "share", "New song index in `added`, `shared` sounds and updated `setlist`."),
            ("assign_rig", Attached, "song part name", "", "Assigned `rig` index and updated `setlist`."),
            ("prepare_song", Attached, "song", "", "Setlist with the song silently cued."),
            ("set_song", Both, "", "song name remove move_to bpm time_signature backing manual_start backing_gain follow_parts notes chart_timing sound_variants stage_layout parts", "Setlist after adding, editing, moving or removing a song."),
            ("select_part", Both, "", "step song part", "Setlist with the active selection. Pass step or song with an optional part."),
            ("select_sound", Both, "song instrument rig", "", "Setlist with the requested instrument sound selected."),
            ("seek_chord", Attached, "song file_id chord_index", "", "Current `file_id`, `chord_index` and `position_seconds`."),
            ("set_jumps", Attached, "song file_id on", "", "Current `song`, `file_id` and `jumps_enabled` flag."),
            ("add_song_from_session", Attached, "session", "name share", "Imported song and sharing information."),
            ("set_show_mode", Attached, "on", "", "Current Show mode settings."),
            ("set_show_control", Both, "show_action", "cc note program channel device device_port scope clear on", "Updated Show controls and changed binding."),
        ],
        "transport" => &[
            ("play", Both, "", "", "Playing and count-in state."),
            ("stop", Both, "", "", "Stopped transport and count-in state."),
            ("set_node_playing", Both, "node playing", "", "Metronome node and playing flag."),
            ("set_bpm", Both, "bpm", "", "Applied tempo in `bpm`."),
            ("set_time_signature", Both, "numerator denominator", "", "Applied time signature."),
            ("set_count_in", Both, "", "enabled bars", "Count-in flag and number of bars."),
            ("play_file", Attached, "path", "gain loop sync beats offset bpm", "Load confirmation text. Read `player.file_id` from status once loaded."),
            ("pause_file", Attached, "file_id", "", "Confirmed `file_id` and `action`."),
            ("resume_file", Attached, "file_id", "", "Confirmed `file_id` and `action`."),
            ("stop_file", Both, "", "file_id", "Stop confirmation text in the app. With `file_id` this needs the app. Headless calls mute the player and return `stopped`."),
            ("restart_file", Attached, "file_id", "", "Confirmed `file_id` and `action`."),
            ("set_ab_loop", Attached, "file_id start_seconds end_seconds", "", "Confirmed `file_id` and `action`. Use original track seconds."),
            ("clear_ab_loop", Attached, "file_id", "", "Confirmed `file_id` and `action`."),
            ("set_practice", Attached, "file_id", "speed_percent semitones", "Current `file_id`, `speed_percent`, `semitones` and `requested_revision`. Supply at least one adjustment."),
            ("set_player", Both, "", "gain loop sync beats offset bpm", "Updated player settings."),
        ],
        "play_notes" => &[
            ("play_note", Both, "", "note notes ms velocity source listen_secs sample_rate channels save_wav", "Note or chord and duration. Supply note or notes. With listen_secs the result includes capture measurements and WAV audio."),
            ("note_on", Both, "note", "velocity source", "Held note, velocity and source. Pair with note_off."),
            ("note_off", Both, "note", "source", "Released note and source."),
            ("panic", Both, "", "", "All-notes-off confirmation."),
            ("set_octave", Attached, "octave", "", "Computer keyboard base octave."),
            ("set_keyboard_mode", Both, "", "mode rig open scale_fold synth_drag", "Updated keyboard mode and settings."),
            ("set_split", Both, "", "node point low_octave high_octave", "Keys node, split point and octave offsets."),
            ("set_scale", Both, "", "node key scale off", "Keys node and selected scale or null."),
            ("set_arp", Both, "node", "mode rate octaves gate swing chord", "Arpeggiator node and changed parameters."),
        ],
        "macros" => &[
            ("set", Attached, "", "macro node name value target_node param knob mix target min max curve invert remove_target", "Updated macro and mapped targets. Identify an existing macro or supply a home node for a new one."),
            ("delete", Attached, "macro", "", "Deleted macro ID."),
            ("set_morph", Attached, "rig", "store value", "Rack morph state after storing a snapshot or setting its value."),
        ],
        "audio_settings" => &[
            ("set_output", Attached, "", "output", "Selected playback device or system default."),
            ("set_backend", Attached, "backend", "", "Requested audio backend."),
            ("set_buffer_size", Attached, "frames", "", "Requested buffer size in frames."),
            ("set_midi_clock", Attached, "", "enabled offset_ms latency_mode song_position output output_enabled follow input", "Updated clock settings and port selection."),
            ("reset_peaks", Both, "", "", "Confirmation that engine timing and xrun counters were reset."),
            ("add_plugin_folder", Both, "format path", "", "Scan folder edit and folder list."),
            ("remove_plugin_folder", Both, "format path", "", "Scan folder edit and remaining folders."),
            ("set_config", Both, "", "show_mode show_leave_hold_secs show_clock_24h show_notes show_rig_meters start_in_show_mode autosave sessions_dir rig_presets_dir songs_dir fx_chains_dir reopen_last_session reopen_last_rig reduce_motion ui_scale cable_opacity cable_tension cpu_overlay system_ime plugin_sandbox midi_through midi_input_names", "Updated preferences and library locations."),
        ],
        "audio_doctor" => &[
            ("", Both, "", "", "System health `summary`, `checks`, `facts` and elapsed `took_ms`."),
        ],
        "listen_master" => &[
            ("", Both, "", "source device seconds wait_for_signal wait_secs threshold_db sample_rate channels include_audio save_wav", "Level, clipping, pitch, stereo and spectral measurements including `peak_dbfs` and `rms_dbfs`. Optional WAV block and saved `wav_path`."),
        ],
        _ => &[],
    }
}

pub(super) fn names(tool: &str) -> Vec<&'static str> {
    operations(tool).iter().map(|op| op.0).filter(|name| !name.is_empty()).collect()
}

fn fields(names: &str) -> Vec<&str> {
    names.split_ascii_whitespace().collect()
}

/// Preserve each wire Tool verbatim. Action metadata lives alongside it so
/// callers can compare tools directly with an MCP tools/list response.
pub(super) fn document() -> Value {
    let mut tools = McpServer::tool_router().list_all();
    tools.sort_by(|a, b| a.name.cmp(&b.name));
    let mut workflows = serde_json::Map::new();
    for tool in &tools {
        let ops: Vec<_> = operations(&tool.name)
            .iter()
            .map(|&(name, mode, required, optional, result)| {
                json!({
                    "value": (!name.is_empty()).then_some(name),
                    "attachedOnly": mode == Mode::Attached,
                    "required": fields(required),
                    "optionalOrConditional": fields(optional),
                    "result": result,
                })
            })
            .collect();
        let properties = tool.input_schema.get("properties");
        let selector = ["action", "what"].into_iter().find(|key| properties.and_then(|p| p.get(key)).is_some());
        workflows.insert(tool.name.to_string(), json!({"selector": selector, "operations": ops}));
    }
    json!({
        "compatibilityVersion": VERSION,
        "tools": tools,
        "workflows": workflows,
        // Exercise the same result builders as real calls. These examples
        // remain valid if the MCP library changes its wire representation.
        "resultExamples": {
            "success": super::ok_json(super::graph_json(&super::Graph::default())).expect("build success example"),
            "error": super::tool_err("node 99 does not exist").expect("build error example"),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn operation_fields_and_selectors_match_the_public_schemas() {
        let doc = document();
        let tools = doc["tools"].as_array().unwrap();
        assert_eq!(doc["workflows"].as_object().unwrap().len(), tools.len());
        for tool in tools {
            let name = tool["name"].as_str().unwrap();
            let read_only = !crate::bridge::refused_while_paused(&json!({"op": "ui", "tool": name}));
            assert_eq!(tool["annotations"]["readOnlyHint"], read_only, "{name}");
            let schema = &tool["inputSchema"];
            let workflow = &doc["workflows"][name];
            let mut fields: BTreeSet<_> =
                schema["properties"].as_object().into_iter().flat_map(|p| p.keys().map(String::as_str)).collect();
            let ops = workflow["operations"].as_array().unwrap();
            assert!(!ops.is_empty(), "missing operations for {name}");
            if let Some(key) = workflow["selector"].as_str() {
                assert!(fields.remove(key));
                assert_eq!(schema["required"], json!([key]), "{name}");
                assert_eq!(schema["properties"][key]["enum"], json!(names(name)), "{name}");
            } else {
                assert_eq!(ops.len(), 1, "{name}");
                assert!(ops[0]["value"].is_null(), "{name}");
            }
            let mut described = BTreeSet::new();
            let mut seen = BTreeSet::new();
            for op in ops {
                let selector = op["value"].as_str().unwrap_or_default();
                assert!(seen.insert(selector), "duplicate {name} {selector}");
                assert!(!op["result"].as_str().unwrap().is_empty());
                let mut arguments = BTreeSet::new();
                for group in ["required", "optionalOrConditional"] {
                    for field in op[group].as_array().unwrap() {
                        let key = field.as_str().unwrap();
                        assert!(arguments.insert(key), "duplicate {key} in {name} {selector}");
                        assert!(fields.contains(key), "unknown {key} in {name} {selector}");
                        described.insert(key);
                    }
                }
            }
            assert_eq!(described, fields, "fields without an operation on {name}");
        }
    }

    /// Check new dispatch arms independently of the schema table. Reading
    /// the patterns avoids executing commands that can write files, change
    /// device settings, play notes or reach a user's running app.
    #[test]
    fn workflow_selectors_cover_dispatch() {
        let source = include_str!("../mcp.rs");
        for tool in McpServer::tool_router().list_all() {
            let name = tool.name.as_ref();
            let selectors = names(name);
            if selectors.is_empty() {
                continue;
            }
            let signature = format!("fn handle_{name}(");
            let (_, rest) = source.split_once(&signature).expect("missing workflow handler");
            let (body, _) = rest.split_once("\n    }").unwrap();
            let mut handled = BTreeSet::new();
            for line in body.lines().filter_map(|line| line.strip_prefix("            ")) {
                let pattern = if let Some((pattern, _)) = line.split_once("=>") {
                    pattern.strip_prefix("action @ (").unwrap_or(pattern)
                } else {
                    continue;
                };
                if pattern.starts_with('"') {
                    handled.extend(pattern.split('"').skip(1).step_by(2));
                }
            }
            // The macro tool validates its selector once before forwarding
            // the entire request, without a separate match arm per action.
            if let Some((_, rest)) = body.split_once("!matches!(action,") {
                handled.extend(rest.split_once(')').unwrap().0.split('"').skip(1).step_by(2));
            }
            assert_eq!(handled, selectors.into_iter().collect(), "dispatch drift in {name}");
        }
    }

    #[test]
    fn success_and_failure_examples_use_the_real_result_envelopes() {
        let doc = document();
        let success = &doc["resultExamples"]["success"];
        assert_eq!(success["isError"], false);
        assert_eq!(success["content"][0]["type"], "text");
        let text = success["content"][0]["text"].as_str().unwrap();
        assert_eq!(serde_json::from_str::<Value>(text).unwrap(), json!({"edges": [], "nodes": []}));
        let failure = &doc["resultExamples"]["error"];
        assert_eq!(failure["isError"], true);
        assert_eq!(failure["content"][0]["text"], "node 99 does not exist");
    }
}
