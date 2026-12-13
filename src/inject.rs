use crate::codes::{KEYS, SHIFTED};
use anyhow::{Result, bail, ensure};
use evdev::{AttributeSet, KeyCode, KeyEvent, RelativeAxisCode, uinput::VirtualDevice};
use std::{
    process::Command,
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};
pub static STOP: AtomicBool = AtomicBool::new(false);
#[derive(Debug, PartialEq, Clone)]
pub enum Step {
    Wait(u64),
    Chord(Vec<u16>, Option<u64>),
}
fn duration(s: &str) -> Result<u64> {
    let s = s.trim();
    ensure!(
        s.len() <= 5 && s.bytes().all(|b| b.is_ascii_digit()),
        "invalid duration"
    );
    let n = s.parse()?;
    ensure!(n <= 60000, "duration exceeds 60s");
    Ok(n)
}
pub fn parse(text: &str) -> Result<Vec<Step>> {
    ensure!(text.len() <= 8192, "macro too long");
    let mut steps = Vec::new();
    let mut game = false;
    for s in text.to_ascii_lowercase().split(',') {
        let mut s = s.trim();
        if let Some(ms) = s.strip_prefix("wait:") {
            steps.push(Step::Wait(duration(ms)?));
            continue;
        }
        let mut hold = None;
        if let Some((a, b)) = s.rsplit_once('@')
            && !((a.trim().is_empty() || a.trim_end().ends_with('+'))
                && (b.trim().is_empty() || b.trim_start().starts_with('+')))
        {
            hold = Some(duration(b)?);
            s = a;
        }
        if s == "+" {
            s = "shift+equal";
        }
        let mut mods = Vec::new();
        let mut keys = Vec::new();
        let mut tokens = s
            .split('+')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .peekable();
        while let Some(token) = tokens.next() {
            let mut key = match token {
                "super" | "meta" => "logo",
                "control" => "ctrl",
                "mouse1" => "mouse_left",
                "mouse2" => "mouse_right",
                "mouse3" => "mouse_middle",
                "mouse4" => "mouse_back",
                "mouse5" => "mouse_forward",
                k => k,
            };
            if let Some((_, base)) = SHIFTED.iter().find(|(k, _)| *k == key) {
                if !mods.contains(&42) {
                    mods.push(42);
                }
                key = base;
            }
            let Some(&(_, code)) = KEYS.iter().find(|(k, _)| *k == key) else {
                bail!("unknown key")
            };
            let dest = if matches!(code, 29 | 42 | 56 | 125) {
                ensure!(tokens.peek().is_some(), "missing key");
                &mut mods
            } else {
                game |= code >= 272 || !keys.is_empty();
                &mut keys
            };
            if !dest.contains(&code) {
                dest.push(code);
            }
        }
        ensure!(!keys.is_empty(), "empty chord");
        mods.extend(keys);
        steps.push(Step::Chord(mods, hold));
    }
    if game {
        for step in &mut steps {
            if let Step::Chord(_, h) = step {
                h.get_or_insert(50);
            }
        }
    }
    Ok(steps)
}
fn sleep(ms: u64) -> Result<()> {
    let until = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < until {
        ensure!(!STOP.load(Ordering::Relaxed), "stopped");
        thread::sleep((until - Instant::now()).min(Duration::from_millis(50)));
    }
    Ok(())
}
fn play(
    steps: &[Step],
    mut emit: impl FnMut(u16, bool) -> Result<()>,
    mut delay: impl FnMut(u64) -> Result<()>,
) -> Result<()> {
    let mut gap = false;
    for step in steps {
        match step {
            Step::Wait(ms) => {
                delay(*ms)?;
                gap = false;
            }
            Step::Chord(keys, hold) => {
                if gap {
                    delay(50)?;
                }
                gap = true;
                let mut held = Vec::new();
                let mut outcome = (|| {
                    for &key in keys {
                        held.push(key);
                        emit(key, true)?;
                    }
                    if let Some(ms) = hold
                        && *ms > 0
                    {
                        delay(*ms)?;
                    }
                    Ok(())
                })();
                for k in held.into_iter().rev() {
                    if let Err(e) = emit(k, false) {
                        let _ = emit(k, false);
                        outcome = Err(e);
                    }
                }
                outcome?;
            }
        }
    }
    Ok(())
}
pub struct Injector {
    keyboard: VirtualDevice,
    mouse: VirtualDevice,
}
impl Injector {
    pub fn open() -> Result<Self> {
        let mut keys = AttributeSet::new();
        let mut buttons = AttributeSet::new();
        for &(_, code) in KEYS {
            if code >= 272 {
                buttons.insert(KeyCode(code));
            } else {
                keys.insert(KeyCode(code));
            }
        }
        let mut axes = AttributeSet::new();
        axes.insert(RelativeAxisCode::REL_X);
        axes.insert(RelativeAxisCode::REL_Y);
        let keyboard = VirtualDevice::builder()?
            .name("logimap virtual keyboard")
            .with_keys(&keys)?
            .build()?;
        let mouse = VirtualDevice::builder()?
            .name("logimap virtual mouse")
            .with_keys(&buttons)?
            .with_relative_axes(&axes)?
            .build()?;
        sleep(50)?;
        Ok(Self { keyboard, mouse })
    }
    pub fn run(&mut self, steps: &[Step]) -> Result<()> {
        play(
            steps,
            |key, down| {
                let device = if key >= 272 {
                    &mut self.mouse
                } else {
                    &mut self.keyboard
                };
                device.emit(&[*KeyEvent::new(KeyCode(key), i32::from(down))])?;
                Ok(())
            },
            sleep,
        )
    }
}
fn command(cmd: &mut Command) -> Result<()> {
    let mut child = cmd.spawn()?;
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            ensure!(status.success(), "injector failed");
            return Ok(());
        }
        if start.elapsed() > Duration::from_secs(2) || STOP.load(Ordering::Relaxed) {
            let _ = child.kill();
            child.wait()?;
            bail!("injector interrupted");
        }
        thread::sleep(Duration::from_millis(5));
    }
}
pub fn fallback(steps: &[Step]) -> Result<()> {
    ensure!(
        steps
            .iter()
            .all(|step| matches!(step, Step::Chord(_, None))),
        "requires uinput"
    );
    let tool = ["wtype", "ydotool", "xdotool"]
        .into_iter()
        .find(|name| {
            std::path::Path::new("/usr/bin").join(name).is_file()
                && (*name != "wtype" || command(Command::new("/usr/bin/wtype").arg("")).is_ok())
        })
        .ok_or_else(|| anyhow::anyhow!("no injector"))?;
    for (i, step) in steps.iter().enumerate() {
        if i > 0 {
            sleep(50)?;
        }
        let Step::Chord(keys, _) = step else {
            bail!("requires uinput")
        };
        let mut cmd = Command::new(format!("/usr/bin/{tool}"));
        let name = |code: &u16| match *code {
            125 => "Super_L".into(),
            29 => "Control_L".into(),
            42 => "Shift_L".into(),
            56 => "Alt_L".into(),
            28 => "Return".into(),
            1 => "Escape".into(),
            104 => "Page_Up".into(),
            109 => "Page_Down".into(),
            26 => "bracketleft".into(),
            27 => "bracketright".into(),
            _ => KEYS
                .iter()
                .find(|(_, c)| c == code)
                .map(|(k, _)| {
                    if k.len() == 1 || matches!(code,12|13|39..=41|43|51..=53|57) {
                        k.to_string()
                    } else {
                        format!("{}{}", k[..1].to_uppercase(), &k[1..])
                    }
                })
                .unwrap_or_default(),
        };
        match tool {
            "ydotool" => {
                cmd.arg("key");
                for k in keys {
                    cmd.arg(format!("{k}:1"));
                }
                for k in keys.iter().rev() {
                    cmd.arg(format!("{k}:0"));
                }
            }
            "wtype" => {
                for k in keys {
                    cmd.arg("-P").arg(name(k));
                }
                for k in keys.iter().rev() {
                    cmd.arg("-p").arg(name(k));
                }
            }
            _ => {
                cmd.arg("key")
                    .arg(keys.iter().map(name).collect::<Vec<_>>().join("+"));
            }
        }
        command(&mut cmd)?;
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn aliases() -> Result<()> {
        for (key, code) in KEYS {
            if [29, 42, 56, 125].contains(code) || *key == "," {
                continue;
            }
            assert_eq!(
                parse(key)?,
                [Step::Chord(vec![*code], (*code >= 272).then_some(50))]
            );
        }
        for i in 1..=5 {
            assert_eq!(
                parse(&format!("mouse{i}"))?,
                [Step::Chord(vec![271 + i], Some(50))]
            );
        }
        assert_eq!(parse("control+ctrl+?")?, parse("ctrl+shift+slash")?);
        assert_eq!(parse("ctrl+@")?, parse("ctrl+shift+2")?);
        assert_eq!(parse("+")?, parse("shift+equal")?);
        assert_eq!(parse("super+meta+logo+a")?, parse("logo+a")?);
        assert_eq!(parse("enter+return")?, [Step::Chord(vec![28], Some(50))]);
        Ok(())
    }
    #[test]
    fn timing() -> Result<()> {
        for (input, times) in [
            ("ctrl+a,b", vec![50]),
            ("mouse1,b", vec![50, 50, 50]),
            ("mouse2@500,wait:300,mouse1", vec![500, 300, 50]),
            ("a@0,wait:0,wait:60000,b", vec![0, 60000]),
            ("s+w+mouse2", vec![50]),
        ] {
            let mut seen = vec![];
            play(
                &parse(input)?,
                |_, _| Ok(()),
                |ms| {
                    seen.push(ms);
                    Ok(())
                },
            )?;
            assert_eq!(seen, times);
        }
        Ok(())
    }
    #[test]
    fn release_on_error() -> Result<()> {
        for failure in 0..=6 {
            let mut events = vec![];
            let mut held = std::collections::HashSet::new();
            let result = play(
                &parse("s+w+mouse_right")?,
                |key, down| {
                    events.push((key, down));
                    if events.len() == failure {
                        bail!("write error");
                    }
                    if down {
                        held.insert(key);
                    } else {
                        held.remove(&key);
                    }
                    Ok(())
                },
                |_| Ok(()),
            );
            assert!(held.is_empty());
            assert_eq!(result.is_ok(), failure == 0);
            if failure == 0 {
                assert_eq!(
                    events,
                    [
                        (31, true),
                        (17, true),
                        (273, true),
                        (273, false),
                        (17, false),
                        (31, false)
                    ]
                );
            }
        }
        Ok(())
    }
    #[test]
    fn reject() {
        for value in [
            "",
            "-1",
            "+1",
            "1.5",
            "nan",
            "inf",
            "1e3",
            "60001",
            "99999999999999999999999",
            "500ms",
            "٥٠٠",
        ] {
            for start in ["a,mouse_left@", "mouse_left,wait:"] {
                assert!(parse(&format!("{start}{value}")).is_err());
            }
        }
        for bad in [
            "",
            "ctrl",
            ",a",
            "a,",
            "a,,b",
            "a,unknown",
            "wait:",
            "wait:60001",
            "wait:-1",
            "x@1.5",
            "@500",
            "s@999999",
            "mouse6",
            "a+alt",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
        for bad in ["a,mouse1", "a,s+w", "a,wait:30", "a,b@0"] {
            assert!(parse(bad).and_then(|s| fallback(&s)).is_err());
        }
    }
}
