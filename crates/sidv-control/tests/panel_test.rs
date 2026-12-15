use sidv_control::command::Command;
use sidv_control::panel::Panel;
use sidv_control::param::SidParam;

#[test]
fn panel_turns_params_into_register_commands_per_sid() {
    let mut panel = Panel::new(8);
    let mut out = Vec::new();
    panel.set(7, SidParam::Freq(0), 0x1234, |c| out.push(c));
    panel.set(7, SidParam::Saw(0), 1, |c| out.push(c));
    panel.set(7, SidParam::Gate(0), 1, |c| out.push(c));
    assert_eq!(
        out,
        [
            Command::WriteReg { sid: 7, reg: 0x00, value: 0x34 },
            Command::WriteReg { sid: 7, reg: 0x01, value: 0x12 },
            Command::WriteReg { sid: 7, reg: 0x04, value: 0x20 },
            Command::WriteReg { sid: 7, reg: 0x04, value: 0x21 },
        ]
    );
    assert_eq!(panel.get(7, SidParam::Freq(0)), 0x1234);
    assert_eq!(panel.get(0, SidParam::Freq(0)), 0, "other chips untouched");
}

#[test]
fn out_of_range_sid_is_ignored() {
    let mut panel = Panel::new(2);
    let mut out = Vec::new();
    panel.set(5, SidParam::Volume, 15, |c| out.push(c));
    assert!(out.is_empty());
    assert_eq!(panel.get(5, SidParam::Volume), 0);
}

#[test]
fn resend_all_restores_every_register() {
    let mut panel = Panel::new(1);
    panel.set(0, SidParam::Volume, 15, |_| {});
    panel.set(0, SidParam::Cutoff, 0x7ff, |_| {});
    let mut out = Vec::new();
    panel.resend(0, |c| out.push(c));
    assert_eq!(out.len(), 25);
    assert_eq!(out[0x18], Command::WriteReg { sid: 0, reg: 0x18, value: 0x0f });
    assert_eq!(out[0x16], Command::WriteReg { sid: 0, reg: 0x16, value: 0xff });
}
