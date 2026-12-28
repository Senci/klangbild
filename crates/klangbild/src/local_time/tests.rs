use super::*;

#[test]
fn local_hits_wait_for_complete_wave_and_take_exact_end_only_in_repeat() {
    for mode in [Mode::HitOnce, Mode::HitRepeat] {
        let mut c = Comparison::default();
        c.arm(mode, at(4000), 48_000);
        c.estimate(at(3999));
        c.advance(|_| Coverage::Ready);
        assert_eq!(c.current, None);
        // Backlog: the middle estimate is too early, but equality is eligible.
        for hit in [4800, 15_120, 15_360] {
            c.estimate(at(hit));
        }
        c.advance(|pass| {
            if pass.end <= 15_359 {
                Coverage::Ready
            } else {
                Coverage::Pending
            }
        });
        assert_eq!(c.current, None);
        let first = Pass {
            start: at(3360),
            end: 15_360,
            trigger: 4800,
        };
        c.advance(|pass| {
            if pass.end <= 15_360 {
                Coverage::Ready
            } else {
                Coverage::Pending
            }
        });
        assert_eq!(c.current, Some(first));
        assert_eq!(c.previous, None);
        c.advance(|_| Coverage::Ready);
        if mode == Mode::HitOnce {
            assert_eq!(c.current, Some(first));
            assert_eq!(c.previous, None);
        } else {
            assert_eq!(
                c.current,
                Some(Pass {
                    start: at(13_920),
                    end: 25_920,
                    trigger: 15_360
                })
            );
            assert_eq!(c.previous, Some(first));
        }
    }
}

#[test]
fn local_hits_do_not_promote_left_underflow_or_unretained_preroll() {
    let mut c = Comparison::default();
    c.arm(Mode::HitOnce, at(0), 48_000);
    for hit in [1200, 4800] {
        c.estimate(at(hit));
    }
    c.advance(|_| Coverage::Missing);
    assert_eq!(c.current, None);
    c.estimate(at(12_000));
    c.advance(|_| Coverage::Ready);
    assert_eq!(c.current.unwrap().start.frame, 10_560);
}

#[test]
fn local_beat_spans_share_exact_boundaries_at_fractional_periods() {
    for (bpm, boundary) in [(120.0, [0, 96_000, 192_000]), (123.0, [0, 93_659, 187_317])] {
        let grid = Grid {
            anchor: at(0),
            bpm,
            rate: 48_000,
        };
        let run = BeatRun::new(grid, 4.0, at(0)).unwrap();
        let mut c = Comparison {
            mode: Mode::Beats,
            beats: Some(run),
            ..Default::default()
        };
        c.advance(|p| {
            if p.end <= boundary[2] {
                Coverage::Ready
            } else {
                Coverage::Pending
            }
        });
        assert_eq!(
            c.previous.map(|p| [p.start.frame, p.end]),
            Some([boundary[0], boundary[1]])
        );
        assert_eq!(
            c.current.map(|p| [p.start.frame, p.end]),
            Some([boundary[1], boundary[2]])
        );
        let exact = BeatRun::new(grid, 4.0, at(boundary[1])).unwrap();
        assert_eq!(exact.next().unwrap().start.frame, boundary[1]);
    }
}

#[test]
fn local_loss_notices_invalidate_only_the_right_state() {
    let mut local = LocalTime::default();
    local.configure(Preferences {
        enabled: true,
        ..Default::default()
    });
    let rate = 48_000;
    assert!(local.anchor(at(2700), rate));
    assert!(local.next_attack(at(4000)));
    local.arm(Mode::HitRepeat, Some(at(4000)), rate);
    let attack = |frame, kind, missed_before, audio_loss_before| AttackEvent {
        at: klangbild_core::Stamp { epoch: 2, frame },
        kind,
        missed_before,
        audio_loss_before,
    };
    local.attack(
        attack(3999, AttackKind::Estimate, false, false),
        at(3999),
        rate,
    );
    assert_eq!(local.grid(Some(at(0).era)).unwrap().anchor, at(2700));
    local.attack(
        attack(4800, AttackKind::Estimate, true, false),
        at(4800),
        rate,
    );
    assert!(local.missed());
    assert_eq!(local.grid(Some(at(0).era)).unwrap().anchor, at(4800));
    local.advance(|_| Coverage::Ready);
    assert!(local.passes()[1].is_some());
    local.attack(
        attack(15_500, AttackKind::LossPending, false, false),
        at(15_500),
        rate,
    );
    assert!(local.grid(Some(at(0).era)).is_none());
    assert_eq!(local.passes(), [None; 2]);
    assert!(!local.next_attack(at(16_000)));
    assert!(!local.anchor(at(16_000), rate));
    local.attack(
        attack(20_000, AttackKind::Resumed, false, false),
        at(20_000),
        rate,
    );
    assert!(!local.anchor(at(19_999), rate));
    assert!(local.anchor(at(20_000), rate));
    local.attack(
        attack(21_000, AttackKind::Gap, false, false),
        at(21_000),
        rate,
    );
    assert!(local.grid(Some(at(0).era)).is_none());
    assert!(local.anchor(at(21_000), rate));
    local.attack(
        attack(25_000, AttackKind::Estimate, true, true),
        at(25_000),
        rate,
    );
    assert!(local.grid(Some(at(0).era)).is_none());
    assert!(local.preferences.enabled);
    assert_eq!(local.preferences.bpm, 120.0);
}

#[test]
fn local_two_one_shots_keep_the_previous_completed_pass() {
    let mut local = LocalTime::default();
    let shot = |local: &mut LocalTime, frame| {
        local.arm(Mode::HitOnce, Some(at(frame - 100)), 48_000);
        let stamp = klangbild_core::Stamp { epoch: 2, frame };
        local.attack(
            AttackEvent::new(stamp, AttackKind::Estimate),
            at(frame),
            48_000,
        );
        local.advance(|_| Coverage::Ready);
    };
    shot(&mut local, 4800);
    shot(&mut local, 19_200);
    assert_eq!(
        local.passes().map(|p| p.map(|p| p.trigger)),
        [Some(4800), Some(19_200)]
    );
    local.advance(|p| {
        if p.trigger == 4800 {
            Coverage::Missing
        } else {
            Coverage::Ready
        }
    });
    assert_eq!(
        local.passes().map(|p| p.map(|p| p.trigger)),
        [None, Some(19_200)]
    );
}

fn at(frame: u64) -> Moment {
    Moment {
        era: Era {
            engine: 1,
            epoch: 2,
        },
        frame,
    }
}

#[test]
fn local_ticks_do_not_accumulate_rounded_periods() {
    let mut grid = Grid {
        anchor: at(200_000_000),
        rate: 48_000,
        bpm: 123.0,
    };
    assert_eq!(grid.tick(0), Some(200_000_000));
    assert_eq!(grid.tick(1), Some(200_023_415));
    assert!(grid.tick(7200).unwrap().abs_diff(368_585_366) <= 1);
    assert!(grid.tick(-7200).unwrap().abs_diff(31_414_634) <= 1);
    grid.rate = 44_100;
    assert!(grid.tick(7200).unwrap().abs_diff(354_887_805) <= 1);
    grid.anchor = at(4);
    assert_eq!(grid.tick(-1), None);
}

#[test]
fn local_tap_uses_bounded_median_and_restarts_at_bad_intervals() {
    let mut taps = Taps::default();
    for t in [0.0, 0.5, 1.0] {
        assert_eq!(taps.tap(t), None);
    }
    assert!((taps.tap(1.5).unwrap() - 120.0).abs() <= 0.01);
    for t in [3.501, 3.751, 5.751] {
        assert_eq!(taps.tap(t), None);
    }
    assert!((taps.tap(6.251).unwrap() - 120.0).abs() <= 0.01);
    assert_eq!(taps.tap(6.251), None);
    for t in [0.0, 0.49, 0.99, 1.79, 2.30] {
        taps.tap(t);
    }
    assert!((taps.tap(2.78).unwrap() - 120.0).abs() <= 0.01);
    taps = Taps::default();
    for t in [0.0, 0.49, 0.99, 1.50] {
        taps.tap(t);
    }
    assert!((taps.tap(2.3).unwrap() - 118.811_881).abs() <= 0.01);
}
