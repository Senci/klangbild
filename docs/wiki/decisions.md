---
title: Decisions
type: decision
updated: 2026-12-31
sources:
  - docs/research/rendering.md
  - docs/research/signal.md
---

# Decisions

Newest last. To reverse a decision, add a row and mark the old one as replaced.

| # | Date | Decision | Why | Cost or risk |
|---|---|---|---|---|
| 1 | 2026-12-26 | egui, egui_dock and wgpu for the interface | Custom shaders inside draggable panels, native Wayland, accessibility support | The look is ours to design; upgrades can break |
| 2 | 2026-12-26 | wgpu 30, not the newest 31 | egui 0.38 requires 30 | Upgrade egui, egui_dock and wgpu together |
| 3 | 2026-12-26 | PipeWire directly, not cpal | Needs per-application streams and strict control over reconnects | More code of our own |
| 4 | 2026-12-26 | The pseudo-spectrogram is a Mel view next to the exact spectrogram | Cheap overview with more room for low frequencies | Band power, not comparable to tone dBFS |
| 5 | 2026-12-26 | Three crates with a frozen contract | Engine and app can be built and tested separately | Contract changes affect both sides |
| 6 | 2026-12-26 | Name: Klangbild ("sound picture") | Owner's choice; free on crates.io and the AUR when checked | An Android TV app uses the same name |
| 7 | 2026-12-26 | Wiki inside the repository, with a lint | Knowledge changes in the same commit as the code | Needs upkeep with each change |
| 8 | 2026-12-26 | Customization and UX are acceptance criteria | Owner requirement; see [user experience](ux.md) | More settings to design, test and migrate |
| 9 | 2026-12-26 | Panels can detach into real system windows | Owner requirement: multi-window use on Hyprland. Replaces the in-window-only floating proposed in the rendering research | Multi-window rendering and restore need testing on Hyprland |
| 10 | 2026-12-26 | VISION 4X is the feature benchmark | Owner requirement: match its core intent with better UX and more flexibility, without copying its visual design | Wider scope: spectrum graph, reference curves, waveform history and channel modes; needs contract changes |
| 11 | 2026-12-26 | Build order: flexible layouts and windows, then linked time, then new instruments | Owner priority; every later view depends on it | Benchmark features arrive after the first working version |
| 12 | 2026-12-26 | Views are linked by audio sample time across panels and windows; freezing never interrupts measuring | Lets one event be inspected everywhere | Needs a bounded history in memory; today's freeze discards data and must change |
| 13 | 2026-12-26 | Each panel chooses stereo, left, right, mid or side | Compare channels side by side | Contract change; spectra per channel mode |
| 14 | 2026-12-26 | Low frequencies get a separate, slower bass analysis with its delay shown | Real extra resolution instead of a cosmetic effect | About 0.17 s delay and more FFT work, only when shown |
| 15 | 2026-12-26 | References come from the user's own live audio or files | Comparable and transparent | No ready-made genre curves |
| 16 | 2026-12-26 | Left out: genre targets, monitoring output, MIDI clock | Little practical value for a standalone analyzer | MIDI can return if a real workflow needs it |
| 17 | 2026-12-26 | First start follows the default system output; demo stays one click away; never a microphone | Useful immediately. Differs from the design study, which starts with the demo | Silence needs a helpful empty state |
| 18 | 2026-12-26 | A chosen device reconnects only on an exact hardware match | Never capture something the user did not choose | Virtual devices need a new selection |
| 19 | 2026-12-26 | True peak is provisional except at 48 kHz | Review measured errors above 1 dB at 96 kHz | A better interpolator is needed later |
| 20 | 2026-12-26 | The contract names the running source, its epoch, the file of a failed audit and unvalidated rates | The final review found results and sources mixed up because the app had to guess | App and engine must be updated together |
| 21 | 2026-12-26 | Files are always audited by the real engine, also while the demo plays | A demo number must never appear under a real file's name | A second engine instance during the demo |
| 22 | 2026-12-26 | Audits are matched by request ID, and Mel bands without data are marked | A path does not identify a request, and missing data looked like silence | App and engine must be updated together |
| 23 | 2026-12-26 | One worker writes and reads layout files, in order, through new temporary files | Concurrent exports could overwrite each other, and an existing file could be damaged | Quitting waits for the file in progress |
| 24 | 2026-12-26 | The settings file is reserved: exports to it are refused, also through links, and an exported layout found there is kept and reported | An export could replace all saved layouts without a word | Settings files need a recognisable entry |
| 25 | 2026-12-26 | One rule for quitting: nothing is lost that the question on screen does not name | Special cases for each kind of work let new work slip through | A failure has to be dismissed or confirmed |
| 26 | 2026-12-27 | Before an export, missing folders are created, the target folder is held open, and the comparison with the settings comes right before the replacement; if it is unclear, the export is refused | A missing folder could change where a path leads after the check | Exports need `/proc`. Another program could still move the settings to the target name in the last instant |
| 27 | 2026-12-27 | An export replaces only an exported layout of the current version or an empty file. Extends 24 and 26 | Comparing paths missed cases three times; content shows what would be lost | Other files need another name, even if the user agreed in a file dialog |
| 28 | 2026-12-27 | Saving replaces only what Klangbild last read or wrote there. A first start needs a reachable folder with nothing at the path | A path can start to lead to settings that nobody has read | An edit by hand or a second instance stops saving until the user chooses "Set aside" |
| 29 | 2026-12-27 | Views exchange moments and frequencies, never pixels, and place everything by audio time stamps in whole samples | Counting rows and rounding widths made picture, ruler and cursor disagree | Every new view with a time axis must use `Timeline` and `Strip` |
| 30 | 2026-12-27 | Linked time is released although pinch on a touchscreen does not work | The reviewer would have waited; everything else passed, and the owner has no touch device | Fixed on 2026-12-27 together with the channel choice; tried only with simulated touch |
| 31 | 2026-12-27 | Klangbild's writers hold `.klangbild.lock` in the destination folder from the check to the rename, and wait at most one second | Two instances could both report a save while one layout was lost | Editors, sync tools and older versions do not know the lock |
| 32 | 2026-12-27 | A file is ours only with everything that every released version wrote, and is copied first if saving would lose any of it. An export is ours only if it holds nothing extra. Extends 24, 27 and 28 | One generic key was enough to take another program's file for settings | Partial files written by hand need "Set aside"; a foreign file with all four entries would still be taken for ours |
| 33 | 2026-12-27 | One spectrum event holds all channels asked for, and the app asks for those of all open panels, visible or not | A row per moment keeps one time axis, and a tab must not have a gap when it is opened | Hidden panels cost engine time and memory |
| 34 | 2026-12-27 | No memory limit for channel histories | A limit of 96 MiB left room for only one channel at FFT 8192 | Five held channels at 8192 take about 350 MiB, and as much on the GPU |
| 35 | 2026-12-27 | Rows of a mono source belong to every channel choice and share memory once the stereo history has expired | Measured audio was called "not analysed" after an undo | Only stereo parts depend on what was asked for |
| 36 | 2026-12-27 | A channel is saved only if it is not stereo, the default | Large settings of the released version stay below the size limit, and older versions need no copy | A missing entry means stereo for good |
| 37 | 2026-12-27 | One `Demand` tells the engine everything that open panels need | A second kind of request would allow states that contradict each other | Every new kind of data extends it |
| 38 | 2026-12-27 | Waveform RMS is mean power in dBFS without the 3.01 dB that some meters add for sines | The design asks for it, and it matches the spectra's power | Other tools can read 3 dB higher |
| 39 | 2026-12-27 | The spectrum graph has no data of its own; it reads the stored rows | A second source could disagree with the spectrogram, and looking back works for free | Levels under -110 dBFS count as -110 in the mean |
| 40 | 2026-12-27 | Each panel decides once per frame what it shows (moment, source, channel, availability), before its title is drawn | Title, legend, reading and screen reader text each worked it out and contradicted each other | New panels read the `Scene` and never ask the timeline on their own |
| 41 | 2026-12-27 | Every spectrum row names its series; both share the time axis and nothing else | Rows of different length and delay must not be mixed in one picture | Each view reads one series |
| 42 | 2026-12-27 | Built-in layouts that are added later come after the user's, and are saved only once changed | An update must not reorder or replace layouts, or push a full settings file over its limit | A user layout of the same name hides the built-in one |
| 43 | 2026-12-28 | A loss is remembered per series, outside its analysis, until a row has told about it | Rebuilding an analysis with another FFT size erased the mark, and panels gave different reasons for the same gap | Every new series needs its own `Loss` |
| 44 | 2026-12-28 | One rule in `axis.rs` for the frequency range of sliders, settings, picture and pointer | The slider allowed ranges that the picture replaced | New frequency views use it |
| 45 | 2026-12-28 | Each named reference is a file of its own in `references/` beside the settings, with band powers and the user's name for it, but no audio, path or source name | References must not make the settings grow, and a shared file must not tell where it came from | A layout names its reference but does not contain it |
| 46 | 2026-12-28 | File references are measured on their own thread, by the same reducer as live ones | Live analysis goes on, and both give the same numbers | A second file decoder can run beside an audit |
| 47 | 2026-12-28 | Averages over time use only rows exactly one hop apart, whose windows end by the chosen moment | Rows can be missing without a reported loss, and a window's centre lies before its last sample | The time shown can be shorter than 30 s |
| 48 | 2026-12-28 | A compressed file without a declared length is reported as having an open end, neither whole nor broken | An estimated length hid missing audio and cut good files short | Such files carry a remark in the audit and as references |
| 49 | 2026-12-28 | `shares.rs` gives the dock fitting shares only while it draws, and its own minimum distance is 0 | egui_dock clamps shares without a drag, and the clamp was saved as an edit | Code that reads shares gets what the user asked for, not what is on screen |
| 50 | 2026-12-28 | Layouts have an identity while the app runs, and jobs name layout and panel; a duplicate gets new panel IDs | Copies shared panel IDs, so a reference could reach the wrong layout | The identity is not saved; code that copies a tree calls `renewed` |
| 51 | 2026-12-28 | One table on the CPU says which bins a line of pixels shows, for shader and pointer | The same formula in Rust and WGSL rounded differently, so a bright pixel could read its neighbour's level | New frequency views use `Bins` and `Scan` |
| 52 | 2026-12-28 | The crosshair stays at the pointer, linked views go to the bin and row that were found | A marker that jumps to the peak would move under the pointer | A linked marker can be a few pixels from the pointer's own height |
| 53 | 2026-12-28 | Local beats are a display grid in the app. Tick `k` is the anchor plus `k` periods, rounded once; phase is never saved | Rounding the period first is 2,634 samples off after 7,200 beats at 123 BPM and 48 kHz. A saved phase means nothing for the next source | No sync with a DAW; phase has to be set again after a loss |
| 54 | 2026-12-28 | Attacks are estimated only on demand, as a stream of their own that tells a missed publication from lost audio | A full queue is no reason to drop the phase, but lost audio is | Consumers must handle four kinds of event |
| 55 | 2026-12-28 | Two passes are compared from the kept history, without a second capture | Nothing is computed twice, and both passes are what the other views show | Waveforms are envelopes, and long spans can outlive the history |
| 56 | 2026-12-28 | The Mid + Side blend reads the rings of Mid and Side. While it is on, one rule disables the channel choice in every menu, the palette and shortcuts | A review found commands that changed the saved channel without any visible effect | New commands must ask the same rule |
| 57 | 2026-12-28 | Clicking the integrated loudness resets all live meters, and says so | It is the reset that already existed, with one meaning everywhere | Peaks and clipping are lost with it; a reset of loudness alone is an [idea](roadmap.md#ideas) |
| 58 | 2026-12-28 | An MP3 is complete only if the packet count that it declares was decoded. Extends 48 | A tolerance hid single missing packets | Padding that was cut off also makes the audit partial |
| 59 | 2026-12-28 | Not done after a code audit: circular FFT buffers, splitting large files by length, broad pedantic lints | No measurement showed a gain, much of the length is tests, and the lints are mostly noise | Revisit with a benchmark or a concrete need |
| 60 | 2026-12-28 | A waveform peak is given as a window of time, apart from the cursor | The engine keeps extremes per block; naming the cursor's time as the peak's was wrong | An exact time needs the sample offset in the contract |

Evidence: 1 and 2 in [rendering research](../research/rendering.md), 3 and 4 in [signal research](../research/signal.md), 5 in [architecture](../architecture.md), 53 to 55 in [signal research](../research/signal.md), 10 to 17 in the [benchmark](../research/benchmark-vision4x.md) and [product design](../research/product-design.md).
