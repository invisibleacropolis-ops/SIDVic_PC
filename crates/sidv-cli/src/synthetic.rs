//! Synthetic test tunes: PSID/RSID headers assembled around hand-assembled 6502
//! code. They are committed to `tests/tunes/synthetic/*.sid` (written by
//! `sidv golden-tunes --write`) and their write logs to
//! `tests/golden/tunes/*.writes.csv`.

/// Load (and init) address of every tune.
const LOAD: u16 = 0x1000;

/// `LDA #$0F : STA $D418 : LDA #$09 : STA $D405 : LDA #$F0 : STA $D406 :
/// LDA #$41 : STA $D404 : LDA #$08 : STA $D403 : RTS`: full volume, a pulse
/// voice with a short decay, gated.
const VOICE_INIT: [u8; 26] = [
    0xA9, 0x0F, 0x8D, 0x18, 0xD4, //
    0xA9, 0x09, 0x8D, 0x05, 0xD4, //
    0xA9, 0xF0, 0x8D, 0x06, 0xD4, //
    0xA9, 0x41, 0x8D, 0x04, 0xD4, //
    0xA9, 0x08, 0x8D, 0x03, 0xD4, //
    0x60,
];

/// `INC $FB : LDA $FB : STA $D401 : ASL A : STA $D400 : RTS`: a stepping pitch.
const PLAY_SWEEP: [u8; 12] = [0xE6, 0xFB, 0xA5, 0xFB, 0x8D, 0x01, 0xD4, 0x0A, 0x8D, 0x00, 0xD4, 0x60];

/// `INC $FB : LDA $FB : STA $D401`: the head of the JAM and endless-play tunes.
const PLAY_HEAD: [u8; 7] = [0xE6, 0xFB, 0xA5, 0xFB, 0x8D, 0x01, 0xD4];

/// A version 2 header (`$7C` bytes) with `name`, followed by `data` at `LOAD`.
fn file(magic: &[u8; 4], name: &str, init: u16, play: u16, speed: u32, songs: u16, data: &[u8]) -> Vec<u8> {
    let mut b = vec![0u8; 0x7C];
    b[0..4].copy_from_slice(magic);
    b[4..6].copy_from_slice(&2u16.to_be_bytes());
    b[6..8].copy_from_slice(&0x7Cu16.to_be_bytes());
    b[8..10].copy_from_slice(&LOAD.to_be_bytes());
    b[10..12].copy_from_slice(&init.to_be_bytes());
    b[12..14].copy_from_slice(&play.to_be_bytes());
    b[14..16].copy_from_slice(&songs.to_be_bytes());
    b[16..18].copy_from_slice(&1u16.to_be_bytes());
    b[18..22].copy_from_slice(&speed.to_be_bytes());
    b[0x16..0x16 + name.len()].copy_from_slice(name.as_bytes());
    b[0x36..0x36 + 10].copy_from_slice(b"SIDVicious");
    b.extend_from_slice(data);
    b
}

/// A PSID: `init` at `LOAD`, `play` right after it.
fn psid(name: &str, init: &[u8], play: &[u8], speed: u32, songs: u16) -> Vec<u8> {
    let play_addr = LOAD + init.len() as u16;
    file(b"PSID", name, LOAD, play_addr, speed, songs, &[init, play].concat())
}

/// Two songs, VBI play. Init stores `song - 1` in the pulse width.
fn vbi() -> Vec<u8> {
    let init = [&[0x8D, 0x02, 0xD4][..], &VOICE_INIT].concat(); // STA $D402
    psid("synthetic VBI", &init, &PLAY_SWEEP, 0, 2)
}

/// CIA 1 timer play (speed bit set).
fn cia() -> Vec<u8> {
    psid("synthetic CIA", &VOICE_INIT, &PLAY_SWEEP, 1, 1)
}

/// Two SIDs (6581 at `$D400`, 8580 at `$D420`), both written by play.
fn two_sid() -> Vec<u8> {
    let init = [
        0xA9, 0x0F, 0x8D, 0x18, 0xD4, 0x8D, 0x38, 0xD4, // volume on both
        0xA9, 0x09, 0x8D, 0x05, 0xD4, 0x8D, 0x25, 0xD4, // attack/decay
        0xA9, 0xF0, 0x8D, 0x06, 0xD4, 0x8D, 0x26, 0xD4, // sustain/release
        0xA9, 0x21, 0x8D, 0x04, 0xD4, // saw + gate
        0xA9, 0x41, 0x8D, 0x24, 0xD4, // pulse + gate
        0xA9, 0x08, 0x8D, 0x23, 0xD4, // pulse width
        0x60,
    ];
    let play = [
        0xE6, 0xFB, 0xA5, 0xFB, 0x8D, 0x01, 0xD4, 0x0A, 0x8D, 0x00, 0xD4, // SID 1
        0x8D, 0x20, 0xD4, 0x49, 0x55, 0x8D, 0x21, 0xD4, // SID 2
        0x60,
    ];
    let mut b = psid("synthetic two SIDs", &init, &play, 0, 1);
    b[4..6].copy_from_slice(&3u16.to_be_bytes());
    b[0x76..0x78].copy_from_slice(&((1u16 << 4) | (2 << 6)).to_be_bytes()); // 6581, 8580
    b[0x7A] = 0x42; // second SID at $D420
    b
}

/// RSID: init sets up a voice, hooks `$0314`, runs CIA 1 timer A (latch
/// `$0FFE`) with its interrupt on, then returns with I clear. The handler
/// steps a counter and leaves through the KERNAL's `JMP $EA31`.
fn rsid() -> Vec<u8> {
    let mut code = vec![
        0x78, // SEI
        0xA9, 0x0F, 0x8D, 0x18, 0xD4, // volume
        0xA9, 0x09, 0x8D, 0x05, 0xD4, // attack/decay
        0xA9, 0xF0, 0x8D, 0x06, 0xD4, // sustain/release
        0xA9, 0x21, 0x8D, 0x04, 0xD4, // saw + gate
        0xA9, 0x00, 0x8D, 0x14, 0x03, // LDA #<irq : STA $0314 (patched below)
        0xA9, 0x00, 0x8D, 0x15, 0x03, // LDA #>irq : STA $0315
        0xA9, 0xFE, 0x8D, 0x04, 0xDC, // latch low
        0xA9, 0x0F, 0x8D, 0x05, 0xDC, // latch high
        0xA9, 0x11, 0x8D, 0x0E, 0xDC, // force load, start
        0xA9, 0x81, 0x8D, 0x0D, 0xDC, // timer A interrupt on
        0x58, 0x60, // CLI : RTS
    ];
    let [lo, hi] = (LOAD + code.len() as u16).to_le_bytes();
    code[22] = lo;
    code[27] = hi;
    code.extend_from_slice(&[
        0xE6, 0xFB, 0xA5, 0xFB, 0x8D, 0x01, 0xD4, // INC $FB : LDA $FB : STA $D401
        0xAD, 0x0D, 0xDC, // LDA $DC0D (acknowledge)
        0x4C, 0x31, 0xEA, // JMP $EA31
    ]);
    file(b"RSID", "synthetic RSID", LOAD, 0, 0, 1, &code)
}

/// Play writes once and then executes a JAM opcode.
fn jam_play() -> Vec<u8> {
    let play = [&PLAY_HEAD[..], &[0x02]].concat();
    psid("synthetic JAM in play", &VOICE_INIT, &play, 0, 1)
}

/// Play writes once and then spins in `JMP *`.
fn endless_play() -> Vec<u8> {
    let play_addr = LOAD + VOICE_INIT.len() as u16;
    let [lo, hi] = (play_addr + PLAY_HEAD.len() as u16).to_le_bytes();
    let play = [&PLAY_HEAD[..], &[0x4C, lo, hi]].concat();
    psid("synthetic endless play", &VOICE_INIT, &play, 0, 1)
}

/// Every synthetic tune as (file stem, file bytes), in a fixed order.
pub fn all() -> Vec<(&'static str, Vec<u8>)> {
    vec![
        ("vbi", vbi()),
        ("cia", cia()),
        ("two_sid", two_sid()),
        ("rsid", rsid()),
        ("jam_play", jam_play()),
        ("endless_play", endless_play()),
    ]
}
