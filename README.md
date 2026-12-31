# Klangbild

A Linux desktop app, written in Rust, for seeing and auditing audio signals. Designed for Hyprland first.

![Klangbild with spectrogram, oscilloscope, stereo field and meters](docs/images/dark.png)

> **Status:** early development, no release yet. It runs from source on Linux; expect rough edges.

## What it does

- **Views:** spectrogram, Mel spectrogram, waveform with running RMS, spectrum graph, finer bass view, oscilloscope, stereo field with correlation and width by band
- **Meters:** loudness (LUFS), true peak, sample peak, clipping, DC offset and quiet-block level
- **Sources:** system output, single applications, microphones, or a built-in demo signal
- **File audit:** measures a whole audio file and shows evidence such as a high-frequency cutoff
- **Exact readings:** the pointer names level, frequency, nearest note and time of what it is on
- **Contrast and tilt:** bring out quiet or high sounds in the spectrograms without changing the levels you read
- **Channels:** stereo, left, right, mid or side for each spectrum, waveform and oscilloscope panel, or mid and side together in one colour blend
- **References:** compare your input with another track, from live audio or a file, per third octave
- **Hits and beats:** a local beat grid with tap tempo, and two hits or beat spans side by side; attacks are estimates
- **Linked time:** point at a moment in one view and see it in the others, across windows; freeze and zoom them together
- **Layouts:** drag, split and tab panels, or detach them into real windows that Hyprland can tile; save, export and switch layouts, or start from one for mixing, bass, mastering or file audits
- **Themes:** light and dark, following the system by default

Measurements that are not fully validated are marked as such. Klangbild does not claim EBU compliance, and a cutoff is a hint, not proof, of a lossy source. Audio is analyzed in memory and never recorded.

| Mix layout | Bass layout, with one linked cursor |
|---|---|
| ![Spectrum graph above a spectrogram and level bars](docs/images/mix.png) | ![Waveform, spectrogram and bass view with a linked cursor](docs/images/bass.png) |

| Light theme | Separate windows |
|---|---|
| ![Light theme](docs/images/light.png) | ![Panels in two windows](docs/images/windows.png) |

## Run it

You need [Rust](https://rustup.rs), PipeWire with its development files, `clang`, `pkg-config` and a Vulkan driver.

```sh
git clone https://github.com/Senci/klangbild
cd klangbild
cargo run --release -p klangbild            # follows your system output
cargo run --release -p klangbild -- --demo  # demo signal
```

To install it for your user with a launcher entry, run `scripts/install.sh`. Run it again after `git pull` to update; `scripts/install.sh --uninstall` removes it.

For window rules, see [Klangbild on Hyprland](docs/hyprland.md).

## First steps

`Ctrl+K` finds every action and shows its shortcut. All shortcuts can be changed in the settings (`Ctrl+,`).

| Keys | Action |
|---|---|
| `Space` | Freeze or resume all linked views |
| Arrow keys, `Esc` | Move the cursor, hide it |
| Wheel, `+`, `-`, `0` | Show less, more or the usual time |
| `R` | Reset the meters |
| `O`, `M` | Panel options, maximize |
| `Ctrl+N` | Move the panel into its own window |
| `B` | Show only the signal |
| `Ctrl+1` to `Ctrl+9` | Switch layout |
| `Ctrl+O` | Audit an audio file |

What each view shows is described in [views](docs/wiki/views.md).

## Development

Run `scripts/check.sh` before committing. Progress, decisions and history are in the [project wiki](docs/wiki/index.md); coding agents start at [AGENTS.md](AGENTS.md).

## License

[MIT](LICENSE) for Klangbild. The locked Linux build has separate [third-party notices](THIRD-PARTY-NOTICES.txt), including font licenses and matching Symphonia source links. See the [redistribution checklist](docs/wiki/development.md#redistribute-the-linux-build) before shipping a binary.
