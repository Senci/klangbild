use klangbild_core::{AnalysisConfig, AttackEvent, AttackKind, Demand, Event, Stamp};

use super::Analyzer;

fn analyzer(rate: u32, channels: usize, enabled: bool) -> Analyzer {
    let mut analyzer = Analyzer::new(rate, channels, 7, AnalysisConfig::default());
    analyzer.observe(&demand(enabled));
    analyzer
}

fn demand(attacks: bool) -> Demand {
    Demand {
        attacks,
        ..Demand::default()
    }
}

fn ingest(analyzer: &mut Analyzer, samples: &[f32], events: &mut Vec<AttackEvent>) {
    analyzer.ingest(samples, &mut |event| {
        if let Event::Attack(attack) = event {
            events.push(attack);
        }
    });
}

fn estimates(events: &[AttackEvent]) -> Vec<u64> {
    events
        .iter()
        .filter(|e| e.kind == AttackKind::Estimate)
        .map(|e| e.at.frame)
        .collect()
}

fn bursts(block: usize, starts: &[usize]) -> Vec<f32> {
    let mut pcm = vec![0.0; starts.last().copied().unwrap_or(0) + 2 * block];
    for &start in starts {
        pcm[start..start + block].fill(0.5);
    }
    pcm
}

#[test]
fn attack_partition_and_native_rate_vectors() {
    for (rate, block, starts, expected) in [
        (48_000, 240, [4800, 7200, 12000], [4800, 12000]),
        (44_100, 221, [4420, 6630, 11050], [4420, 11050]),
    ] {
        let pcm = bursts(block, &starts);
        for chunk in [1, 173, 256, pcm.len()] {
            let mut analyzer = analyzer(rate, 1, true);
            let mut events = Vec::new();
            // Vary the slice size on every other call as well as trying whole input.
            let mut offset = 0;
            while offset < pcm.len() {
                let size = if chunk == 173 && offset % 2 == 0 {
                    109
                } else {
                    chunk
                };
                let end = (offset + size).min(pcm.len());
                ingest(&mut analyzer, &pcm[offset..end], &mut events);
                offset = end;
            }
            assert_eq!(estimates(&events), expected, "rate {rate}, chunk {chunk}");
            assert!(events.iter().all(|e| e.at.epoch == 7));
        }
    }
}

#[test]
fn attack_holdoff_uses_accepted_starts_but_updates_previous_energy() {
    for (starts, expected) in [
        (&[4800, 9600][..], &[4800, 9600][..]),
        (&[4800, 9360, 9600][..], &[4800][..]),
        (&[4800, 9360, 9840][..], &[4800, 9840][..]),
    ] {
        let mut analyzer = analyzer(48_000, 1, true);
        let mut events = Vec::new();
        ingest(&mut analyzer, &bursts(240, starts), &mut events);
        assert_eq!(estimates(&events), expected, "{starts:?}");
    }
    // At 44.1 kHz 19 blocks are inside holdoff, 20 are outside.
    let mut it = analyzer(44_100, 1, true);
    let mut events = Vec::new();
    ingest(&mut it, &bursts(221, &[221, 4420, 4862]), &mut events);
    assert_eq!(estimates(&events), [221, 4862]);
}

#[test]
fn attack_waits_for_complete_blocks_and_estimates_the_block_start() {
    let mut it = analyzer(48_000, 1, true);
    let mut events = Vec::new();
    ingest(&mut it, &[0.0; 5038], &mut events);
    ingest(&mut it, &[0.5], &mut events);
    assert!(events.is_empty());
    ingest(&mut it, &[0.5], &mut events);
    assert_eq!(estimates(&events), [4800]);
}

#[test]
fn attack_does_not_invent_transients_in_quiet_or_steady_input() {
    for pcm in [vec![0.0; 720], vec![0.5; 720], vec![0.125; 720], {
        let mut pcm = vec![0.0; 719];
        pcm[240..480].fill(0.005);
        pcm[600..].fill(0.5); // last block is loud but incomplete
        pcm
    }] {
        let mut it = analyzer(48_000, 1, true);
        let mut events = Vec::new();
        ingest(&mut it, &pcm, &mut events);
        assert!(
            events.is_empty(),
            "steady, subthreshold or incomplete block"
        );
    }
}

#[test]
fn attack_averages_physical_channel_power_with_an_inclusive_ratio() {
    for (previous, current, expected) in [
        ([0.0, 0.0], [0.5, -0.5], true),
        ([0.0, 0.0], [0.5, 0.0], true),
        ([0.0, 0.0], [0.012, 0.0], false),
        ([0.125, 0.125], [0.25, 0.5], true),
        ([0.125, 0.125], [0.25, 0.5_f32.next_down()], false),
    ] {
        let mut it = analyzer(48_000, 2, true);
        let mut events = Vec::new();
        ingest(&mut it, &previous.repeat(240), &mut events);
        ingest(&mut it, &current.repeat(240), &mut events);
        assert_eq!(!events.is_empty(), expected, "{previous:?} {current:?}");
    }
}

#[test]
fn attack_restarts_at_actual_gap_even_if_the_meter_is_reset() {
    for gap in [0, 2] {
        let mut it = analyzer(48_000, 1, true);
        let mut events = Vec::new();
        ingest(&mut it, &[0.0; 240], &mut events);
        ingest(&mut it, &[0.5; 100], &mut events);
        it.reset_meters();
        ingest(&mut it, &[0.5; 140], &mut events);
        assert_eq!(estimates(&events), [240]);
        it.gap(gap);
        ingest(&mut it, &[0.5; 240], &mut events);
        ingest(&mut it, &[0.0; 240], &mut events);
        ingest(&mut it, &[0.5; 240], &mut events);
        assert_eq!(
            events,
            [
                AttackEvent::new(
                    Stamp {
                        epoch: 7,
                        frame: 240
                    },
                    AttackKind::Estimate
                ),
                AttackEvent::new(
                    Stamp {
                        epoch: 7,
                        frame: 480 + gap
                    },
                    AttackKind::Gap
                ),
                AttackEvent::new(
                    Stamp {
                        epoch: 7,
                        frame: 960 + gap
                    },
                    AttackKind::Estimate
                ),
            ]
        );
    }
}

#[test]
fn attack_nonfinite_frame_clears_a_partial_block_and_announces_trailing_loss() {
    let mut it = analyzer(48_000, 2, true);
    let mut events = Vec::new();
    ingest(&mut it, &[0.0; 598], &mut events);
    ingest(&mut it, &[0.5, f32::NAN], &mut events);
    assert_eq!(
        events,
        [AttackEvent::new(
            Stamp {
                epoch: 7,
                frame: 300
            },
            AttackKind::Gap
        )]
    );
    ingest(&mut it, &[0.5; 480], &mut events);
    ingest(&mut it, &[0.0; 480], &mut events);
    ingest(&mut it, &[0.5; 480], &mut events);
    assert_eq!(estimates(&events), [780]);
}

#[test]
fn attack_demand_off_discards_history_and_same_demand_does_not() {
    let mut it = analyzer(48_000, 1, false);
    let mut events = Vec::new();
    ingest(&mut it, &bursts(240, &[240, 5040]), &mut events);
    assert!(events.is_empty());
    it.observe(&demand(true));
    ingest(&mut it, &[0.0; 240], &mut events);
    ingest(&mut it, &[0.5; 100], &mut events);
    it.observe(&demand(false));
    ingest(&mut it, &[0.0; 7], &mut events);
    it.observe(&demand(true));
    ingest(&mut it, &[0.5; 240], &mut events);
    ingest(&mut it, &[0.0; 240], &mut events);
    it.observe(&demand(true));
    ingest(&mut it, &[0.5; 240], &mut events);
    assert_eq!(estimates(&events), [6347]);
}
