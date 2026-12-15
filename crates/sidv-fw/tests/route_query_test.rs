//! Shared assignment policy and real firmware evaluation, without mock sources.
use sidv_fw::RegWrite;
use sidv_fw::os::modulation::{
    MatrixSlot, ModSource, RouteOrigin, assigned_routes, destination_assigned,
};
use sidv_fw::os::{Engine, Patch};
use sidv_fw::param::{ParamId, matrix_id};

const CUTOFF: ParamId = ParamId(96);
const VOLTAGE: ParamId = ParamId(292);

#[test]
fn enumeration_preserves_origin_order_and_duplicate_destinations() {
    let mut p = Patch::default();
    p.env[0].dest = Some(CUTOFF);
    p.env[3].dest = Some(CUTOFF);
    p.lfo[1].dest = Some(VOLTAGE);
    p.lfo[2].dest = Some(CUTOFF);
    for k in [0, 63] {
        p.matrix[k] = MatrixSlot {
            source: Some(ModSource::Ctrl(0)),
            dest: Some(CUTOFF),
            ..MatrixSlot::EMPTY
        };
    }
    let origins: Vec<_> = assigned_routes(&p).map(|r| r.origin).collect();
    assert_eq!(
        origins,
        [
            RouteOrigin::Env(0),
            RouteOrigin::Env(3),
            RouteOrigin::Lfo(1),
            RouteOrigin::Lfo(2),
            RouteOrigin::Matrix(0),
            RouteOrigin::Matrix(63)
        ]
    );
    assert_eq!(assigned_routes(&p).filter(|r| r.dest == CUTOFF).count(), 5);
    assert!(destination_assigned(&p, VOLTAGE));
    p.env[0].dest = Some(ParamId(u16::MAX));
    assert!(!assigned_routes(&p).any(|r| r.origin == RouteOrigin::Env(0)));
}

#[test]
fn assignment_is_independent_of_the_real_current_offset() {
    let mut p = Patch::default();
    p.matrix[0] = MatrixSlot {
        source: Some(ModSource::Ctrl(0)),
        dest: Some(VOLTAGE),
        via: Some(ModSource::Ctrl(1)),
        bias: 64,
        ..MatrixSlot::EMPTY
    };
    let mut e = Engine::new(p, 100.0, 985248.0);
    assert!(destination_assigned(&e.patch, VOLTAGE));
    let route = assigned_routes(&e.patch).next().unwrap();
    assert_eq!(route.offset(|s| e.source(s)), 0.0);
    e.patch.matrix[0].amount = 127;
    e.patch.ctrl[0] = 127;
    assert!(destination_assigned(&e.patch, VOLTAGE));
    assert_eq!(
        assigned_routes(&e.patch)
            .next()
            .unwrap()
            .offset(|s| e.source(s)),
        0.0,
        "Via is zero"
    );
    e.patch.ctrl[1] = 127;
    assert_eq!(
        assigned_routes(&e.patch)
            .next()
            .unwrap()
            .offset(|s| e.source(s)),
        1.0
    );
}

#[test]
fn zero_amount_voltage_stays_reachable_when_another_slot_opens_it() {
    let mut p = Patch::default();
    p.ctrl[0] = 127;
    p.matrix[0] = MatrixSlot {
        source: Some(ModSource::Ctrl(0)),
        dest: Some(VOLTAGE),
        bias: 64,
        ..MatrixSlot::EMPTY
    };
    p.matrix[1] = MatrixSlot {
        source: Some(ModSource::Ctrl(1)),
        dest: Some(matrix_id(0, false)),
        amount: 127,
        bias: 64,
        ..MatrixSlot::EMPTY
    };
    assert!(destination_assigned(&p, VOLTAGE));
    let mut e = Engine::new(p, 100.0, 985248.0);
    let mut writes = [RegWrite::default(); 25];
    e.tick(&mut writes);
    assert_eq!(e.chip_mod().offsets[4], 0.0);
    e.patch.ctrl[1] = 127;
    e.tick(&mut writes);
    assert_eq!(e.chip_mod().offsets[4], 120.0);
    assert_eq!(
        e.patch.matrix[0].amount, 0,
        "base assignment stays unchanged"
    );
    assert_eq!(
        e.effective().matrix[0].amount,
        127,
        "one-level first pass opens the route"
    );
}
