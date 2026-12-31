---
title: Roadmap
type: status
updated: 2026-12-31
sources:
  - docs/research/product-design.md
  - docs/research/benchmark-vision4x.md
---

# Roadmap

What the [product design](../research/product-design.md) asked for, what became of it, and ideas beyond it. Current work is in [status](status.md). Nothing here is scheduled until it is listed there.

## Design coverage

The design's build steps P0.1 to P2.3 are done, apart from the parts below.

| Part of the design | State |
|---|---|
| Workspace, windows, layouts, bare mode | Built |
| One time axis across windows, freeze, zoom | Built. A panel is linked or has its own time; the design's lettered link groups are open |
| Channel choice, spectrum graph with 24, 48 or 96 columns, waveform with RMS, bass view | Built |
| References and difference view | Built |
| Five layouts by task | Built. Overview stays the default, not Mix |
| Attack estimates, local beats, hit comparison | Built |
| First start | Built differently: it follows the system output, not the demo ([decision 17](decisions.md)) |
| History limit of 128 MiB | Dropped ([decision 34](decisions.md)) |
| Pinned cursor and time selection | Open |
| Waveform zoom down to single samples | Open. The shortest span is 1 s, and only blocks of up to 32 samples are kept |
| Running RMS in the meters | Open. The waveform has it |
| Waveform tint by frequency band, mark for sustained bins (P2.4) | Open and optional; leave out if they hurt small tiles |
| Release measurements: long run, latency, stalls | Open; see [status](status.md#known-gaps) |
| Genre targets, monitoring, MIDI clock | Left out ([decision 16](decisions.md)) |

## Ideas

From a ranked list of 50 made on 2026-12-28, ordered by value for everyday mixing, then effort and confidence. The numbers are those of that list. Six are built and left out here: reference capture (7), difference view (8), tap tempo (17), downbeat at the cursor (18), tilt (22) and contrast (24).

**Suggested start:** snap to a peak, pin it, measure the next peak against it (1, 2, 3).

| Tier | Inspect and navigate | Judge and compare |
|---|---|---|
| **S** build next | 1 snap to nearby peaks · 2 pin a crosshair · 3 compare two pins: time, level, interval · 4 harmonic guides · 5 bass magnifier | 6 mono fold-down loss by band · 9 reset of LUFS alone · 10 loudness history |
| **A** high daily value | 16 piano-key frequency ruler · 19 jump between attack marks · 20 kick-to-bass timing | 11 correlation by frequency · 12 side energy over time by band · 13 left/right imbalance by frequency · 14 clickable clipping timeline · 15 peak-to-loudness ratio |
| **B** deeper analysis | 21 persistent resonances · 23 fractional-octave smoothing · 25 frequency resolution at the cursor | 26 statistics of a selected range · 27 compare two passages · 28 loudness-matched reference · 29 crest-factor history · 30 loudness range with coverage |
| **C** personal workspace | 31 concert tuning · 32 sharp or flat names · 33 highlight a key and scale · 38 named frequency bookmarks · 39 groups of linked panels · 40 focus on one band | 34 own Mid and Side colours · 35 balance marker that needs no colour · 36 short or detailed readings · 37 copy a reading as text |
| **D** prototype first | 41 bass fundamental with confidence · 42 pitch drift · 43 tuning offset of a passage · 44 key changes · 45 tempo drift | 46 harmonic and percussive parts · 47 masking between sources · 48 delay between channels · 49 resonance decay · 50 comparison report |

Tier D needs estimates that can be wrong. Show them as estimates, as `Reading` and the [measurement rules](measurements.md#wording) demand. Idea 47 needs a second input at the same time, which the design excludes.

## Refactoring that was looked at and left

An audit on 2026-12-28 kept the cheap wins (reserved buffers, no copied curve points, more Clippy lints) and left three things; see [decision 59](decisions.md).
