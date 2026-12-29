//! Interactive terminal UI built with ratatui + crossterm.

mod app;
mod input;
mod ui;

pub use app::{App, Modal};
pub use ui::draw;

use std::io::{self, Write};
use std::time::Duration;

use anyhow::Result;
use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{
    self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
    Event, KeyEventKind, MouseButton, MouseEventKind,
};
use ratatui::crossterm::execute;

use crate::core;
use crate::engine::Engine;

/// Run the TUI until the user quits. The core (if started) keeps running in
/// the background after the TUI exits.
pub fn run(engine: Engine) -> Result<()> {
    let mut app = App::new(engine)?;

    // Restore the terminal even if a panic happens in the UI thread.
    std::panic::set_hook(Box::new(|info| {
        let _ = execute!(io::stdout(), DisableMouseCapture, DisableBracketedPaste);
        let _ = ratatui::try_restore();
        eprintln!("clush TUI error: {info}");
    }));

    let mut terminal = ratatui::try_init()?;
    // Bracketed paste lets forms accept multi-character paste; mouse capture
    // enables clicking tabs, buttons, list rows and wheel scrolling.
    let _ = execute!(io::stdout(), EnableBracketedPaste, EnableMouseCapture);

    let result = event_loop(&mut terminal, &mut app);

    let _ = execute!(io::stdout(), DisableMouseCapture, DisableBracketedPaste);
    let _ = ratatui::try_restore();
    result?;

    if let Some(state) = app.engine.live_core_state() {
        println!(
            "clush: core is still running in the background (pid {}, proxy port {}). Use `clush stop` to stop it.",
            state.pid, app.cfg.proxy.mixed_port
        );
    }
    Ok(())
}

fn event_loop(terminal: &mut DefaultTerminal, app: &mut App) -> Result<()> {
    loop {
        app.on_tick();
        app.pump_events();
        if let Some((core_path, retry)) = app.take_tun_elevation() {
            let _ = execute!(io::stdout(), DisableMouseCapture, DisableBracketedPaste);
            let _ = io::stdout().flush();
            let suspend = ratatui::try_restore();
            let result = suspend.map_err(anyhow::Error::from).and_then(|()| {
                let result = core::elevate_tun_capability(&core_path);
                match &result {
                    Ok(()) => println!("\nCAP_NET_ADMIN granted to {}.", core_path.display()),
                    Err(e) => eprintln!("\nTUN privilege elevation failed: {e:#}"),
                }
                println!("Press Enter to return to clush...");
                let mut line = String::new();
                let _ = io::stdin().read_line(&mut line);
                result
            });
            *terminal = ratatui::try_init()?;
            let _ = execute!(io::stdout(), EnableBracketedPaste, EnableMouseCapture);
            let _ = terminal.clear();
            match result {
                Ok(()) => app.retry_tun_action(retry),
                Err(e) => app.tun_elevation_failed(&format!("{e:#}")),
            }
            continue;
        }
        terminal.draw(|frame| ui::draw(frame, app))?;
        if app.should_quit {
            break;
        }
        // Handle one terminal event per iteration so hit regions are rebuilt
        // after state changes before another mouse click can be processed.
        if event::poll(Duration::from_millis(100))? {
            match event::read()? {
                Event::Key(key) if key.kind == KeyEventKind::Press => app.on_key(key),
                Event::Paste(text) => app.on_paste(&text),
                Event::Mouse(mouse) => match mouse.kind {
                    MouseEventKind::Down(MouseButton::Left) => {
                        app.on_mouse_click(mouse.column, mouse.row)
                    }
                    MouseEventKind::ScrollUp => app.on_mouse_wheel(true),
                    MouseEventKind::ScrollDown => app.on_mouse_wheel(false),
                    _ => {}
                },
                _ => {}
            }
        }
    }
    Ok(())
}
