//! What the wheel does over the grid: a program that asked for the mouse
//! hears of the turn, one that fills the screen and did not gets arrow
//! keys, and at the prompt the view goes through the scrollback.

use alacritty_terminal::term::TermMode;
use gpui::{Pixels, Point};

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Wheel {
    /// Bytes for the program.
    Program(Vec<u8>),
    /// The scrollback, by this many lines; up is positive.
    Scrollback(i32),
}

/// How far up `delta` goes. The platform turns a mouse's wheel sideways
/// under Shift, and nothing here scrolls sideways.
pub(crate) fn upright(delta: Point<Pixels>, shift: bool) -> Pixels {
    if shift && delta.y == Pixels::ZERO {
        delta.x
    } else {
        delta.y
    }
}

/// A turn of `lines` (up is positive) over the screen's cell `at` (column,
/// row), from 0. `notch` is a mouse's: its lines are one report, since a
/// program scrolls several lines for each. Shift keeps the wheel for the
/// scrollback, as it does in every terminal.
pub(crate) fn turn(
    lines: i32,
    notch: bool,
    at: (usize, usize),
    shift: bool,
    mode: TermMode,
) -> Wheel {
    if shift {
        return Wheel::Scrollback(lines);
    }
    let up = lines > 0;
    let count = lines.unsigned_abs() as usize;
    if mode.intersects(TermMode::MOUSE_MODE) {
        let times = if notch { 1 } else { count };
        return Wheel::Program(report(if up { 64 } else { 65 }, at, mode).repeat(times));
    }
    if mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) {
        let arrow: &[u8] = match (up, mode.contains(TermMode::APP_CURSOR)) {
            (true, true) => b"\x1bOA",
            (true, false) => b"\x1b[A",
            (false, true) => b"\x1bOB",
            (false, false) => b"\x1b[B",
        };
        return Wheel::Program(arrow.repeat(count));
    }
    Wheel::Scrollback(lines)
}

/// A mouse report of `button`, in the encoding the program chose. The
/// oldest cannot name a cell past 223, so it says nothing there.
fn report(button: u8, (column, row): (usize, usize), mode: TermMode) -> Vec<u8> {
    let (column, row) = (column + 1, row + 1);
    if mode.contains(TermMode::SGR_MOUSE) {
        return format!("\x1b[<{button};{column};{row}M").into_bytes();
    }
    let mut bytes = vec![0x1b, b'[', b'M', 32 + button];
    for place in [column, row] {
        let place = 32 + place;
        if place < 128 || (place <= 255 && !mode.contains(TermMode::UTF8_MOUSE)) {
            bytes.push(place as u8);
        } else if let Some(wide) = char::from_u32(place as u32)
            .filter(|_| mode.contains(TermMode::UTF8_MOUSE) && place < 2048)
        {
            bytes.extend_from_slice(wide.encode_utf8(&mut [0; 2]).as_bytes());
        } else {
            return Vec::new();
        }
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    fn program(lines: i32, notch: bool, mode: TermMode) -> String {
        match turn(lines, notch, (4, 9), false, mode) {
            Wheel::Program(bytes) => String::from_utf8(bytes).unwrap(),
            Wheel::Scrollback(lines) => panic!("scrolled {lines}"),
        }
    }

    #[test]
    fn at_the_prompt_the_wheel_is_the_scrollbacks() {
        let mode = TermMode::ALTERNATE_SCROLL;
        assert_eq!(turn(3, true, (0, 0), false, mode), Wheel::Scrollback(3));
        assert_eq!(turn(-3, true, (0, 0), false, mode), Wheel::Scrollback(-3));
    }

    #[test]
    fn a_program_that_fills_the_screen_gets_arrows_as_it_reads_them() {
        let screen = TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL;
        assert_eq!(program(2, true, screen), "\x1b[A\x1b[A");
        assert_eq!(program(-1, true, screen), "\x1b[B");
        assert_eq!(
            program(-2, true, screen | TermMode::APP_CURSOR),
            "\x1bOB\x1bOB"
        );
        assert_eq!(
            turn(2, true, (0, 0), false, TermMode::ALT_SCREEN),
            Wheel::Scrollback(2),
            "it turned alternate scroll off"
        );
    }

    #[test]
    fn a_program_that_asked_for_the_mouse_gets_a_report_a_notch() {
        let mouse =
            TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL | TermMode::MOUSE_REPORT_CLICK;
        assert_eq!(
            program(3, true, mouse | TermMode::SGR_MOUSE),
            "\x1b[<64;5;10M"
        );
        assert_eq!(
            program(-3, true, mouse | TermMode::SGR_MOUSE),
            "\x1b[<65;5;10M"
        );
        assert_eq!(
            program(2, false, mouse | TermMode::SGR_MOUSE),
            "\x1b[<64;5;10M".repeat(2),
            "a trackpad's lines"
        );
        assert_eq!(program(1, true, mouse), "\x1b[M`%*");
        let far = |mode| turn(1, true, (300, 0), false, mode);
        assert_eq!(
            far(mouse),
            Wheel::Program(Vec::new()),
            "a cell the encoding cannot name"
        );
        assert_eq!(
            far(mouse | TermMode::UTF8_MOUSE),
            Wheel::Program("\x1b[M`\u{14d}!".as_bytes().to_vec())
        );
    }

    #[test]
    fn shift_keeps_the_wheel_for_the_scrollback() {
        let mouse = TermMode::ALT_SCREEN | TermMode::MOUSE_MOTION | TermMode::SGR_MOUSE;
        assert_eq!(turn(3, true, (0, 0), true, mouse), Wheel::Scrollback(3));
        let (three, none) = (gpui::px(3.), Pixels::ZERO);
        for delta in [gpui::point(three, none), gpui::point(none, three)] {
            assert_eq!(upright(delta, true), three, "turned sideways or not");
        }
        assert_eq!(upright(gpui::point(three, none), false), none);
    }
}
