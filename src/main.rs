mod donut;
mod terminal;

use std::io::{self, Write};
use std::time::{Duration, Instant};

use donut::DonutRenderer;
use terminal::{TerminalGuard, stop_requested, terminal_size};

struct Config {
    fps: u64,
    speed: f32,
    frames: Option<usize>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            fps: 60,
            speed: 1.0,
            frames: None,
        }
    }
}

fn parse_args_from<I>(args: I) -> Result<Option<Config>, String>
where
    I: IntoIterator<Item = String>,
{
    let mut cfg = Config::default();
    let mut args = args.into_iter();

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                print_help();
                return Ok(None);
            }
            "--fps" => {
                let val = args.next().ok_or("missing value for --fps")?;
                let fps: u64 = val
                    .parse()
                    .map_err(|_| format!("invalid --fps value: {val}"))?;
                cfg.fps = fps.clamp(1, 240);
            }
            "--speed" => {
                let val = args.next().ok_or("missing value for --speed")?;
                let speed: f32 = val
                    .parse()
                    .map_err(|_| format!("invalid --speed value: {val}"))?;
                if !speed.is_finite() || speed < 0.0 {
                    return Err(format!("invalid --speed value: {val}"));
                }
                cfg.speed = speed;
            }
            "--frames" => {
                let val = args.next().ok_or("missing value for --frames")?;
                let frames: usize = val
                    .parse()
                    .map_err(|_| format!("invalid --frames value: {val}"))?;
                cfg.frames = Some(frames);
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }

    Ok(Some(cfg))
}

fn parse_args() -> Result<Option<Config>, String> {
    parse_args_from(std::env::args().skip(1))
}

fn print_help() {
    println!(
        "Donut - 3D rotating ASCII torus in the terminal\n\
         \n\
         USAGE:\n\
         \tDonut [OPTIONS]\n\
         \n\
         OPTIONS:\n\
         \t--fps <N>      Target frames per second (1-240, default: 60)\n\
         \t--speed <X>    Rotation speed multiplier (default: 1.0)\n\
         \t--frames <N>   Render N frames and exit\n\
         \t-h, --help     Print help information\n\
         \n\
         CONTROLS:\n\
         \tPress q, Esc, or Ctrl+C to exit."
    );
}

fn run(cfg: Config) -> io::Result<()> {
    let guard = TerminalGuard::enter()?;
    let (init_cols, init_rows) = terminal_size();
    let mut renderer = DonutRenderer::new(init_cols, init_rows);
    let mut frame_buf = String::with_capacity(init_cols * init_rows * 2);

    // Match the classic donut.c rotation ratio (A rotates twice as fast as B)
    // and smooth angular velocity seen in the reference terminal animation.
    const BASE_RAD_PER_SEC_A: f32 = 1.6;
    const BASE_RAD_PER_SEC_B: f32 = 0.8;

    let frame_duration = Duration::from_secs_f64(1.0 / cfg.fps as f64);
    let mut angle_a = 0.0_f32;
    let mut angle_b = 0.0_f32;
    let mut rendered_frames = 0_usize;
    let mut last_tick = Instant::now();
    let mut next_frame = last_tick;

    loop {
        if stop_requested() || guard.poll_quit_key() {
            break;
        }
        if let Some(limit) = cfg.frames
            && rendered_frames >= limit
        {
            break;
        }

        let (cols, rows) = terminal_size();
        if renderer.resize(cols, rows) && guard.is_tty() {
            let mut stdout = io::stdout().lock();
            stdout.write_all(b"\x1b[2J")?;
        }

        renderer.render(angle_a, angle_b);

        if guard.is_tty() {
            renderer.write_ansi_frame(&mut frame_buf);
            let mut stdout = io::stdout().lock();
            stdout.write_all(frame_buf.as_bytes())?;
            stdout.flush()?;
        } else {
            let plain = renderer.to_plain_text();
            let mut stdout = io::stdout().lock();
            if rendered_frames > 0 {
                writeln!(stdout)?;
            }
            writeln!(stdout, "{plain}")?;
            stdout.flush()?;
        }

        rendered_frames += 1;
        if let Some(limit) = cfg.frames
            && rendered_frames >= limit
        {
            break;
        }

        next_frame += frame_duration;
        while let Some(remaining) = next_frame.checked_duration_since(Instant::now()) {
            if stop_requested() || guard.poll_quit_key() {
                break;
            }
            std::thread::sleep(remaining.min(Duration::from_millis(20)));
        }
        if Instant::now() > next_frame + frame_duration {
            next_frame = Instant::now();
        }

        let after_sleep = Instant::now();
        let step_dt = if guard.is_tty() {
            (after_sleep - last_tick).as_secs_f32().min(0.1)
        } else {
            0.05
        };
        last_tick = after_sleep;

        angle_a = (angle_a + BASE_RAD_PER_SEC_A * cfg.speed * step_dt) % std::f32::consts::TAU;
        angle_b = (angle_b + BASE_RAD_PER_SEC_B * cfg.speed * step_dt) % std::f32::consts::TAU;
    }

    Ok(())
}

fn main() {
    let cfg = match parse_args() {
        Ok(Some(cfg)) => cfg,
        Ok(None) => return,
        Err(err) => {
            eprintln!("error: {err}");
            std::process::exit(2);
        }
    };

    if let Err(err) = run(cfg)
        && err.kind() != io::ErrorKind::BrokenPipe
    {
        eprintln!("error: {err}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_flags_and_clamps_fps() {
        let args = vec![
            "--fps".to_string(),
            "999".to_string(),
            "--speed".to_string(),
            "1.5".to_string(),
            "--frames".to_string(),
            "10".to_string(),
        ];
        let cfg = parse_args_from(args).unwrap().unwrap();
        assert_eq!(cfg.fps, 240);
        assert!((cfg.speed - 1.5).abs() < f32::EPSILON);
        assert_eq!(cfg.frames, Some(10));
    }

    #[test]
    fn rejects_negative_or_unknown_flags() {
        assert!(parse_args_from(vec!["--speed".into(), "-1".into()]).is_err());
        assert!(parse_args_from(vec!["--bogus".into()]).is_err());
    }
}
