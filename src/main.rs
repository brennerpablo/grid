//! grid — a fast, keyboard-first viewer for spreadsheets (CSV, TSV, Excel, ODS).

mod app;
mod colmenu;
mod data;
mod grid;
mod insights;
mod insights_view;
#[cfg(target_os = "macos")]
mod macos;
mod query;
mod search;
mod theme;
mod util;

use std::path::PathBuf;

use eframe::egui;

/// `grid --insights [--max-rows N] files…`: prints the quick insights of
/// each file (every sheet of a workbook) and exits, without a window.
fn print_insights(args: &[String]) {
    let mut opts = insights::Options::default();
    let mut files = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == "--max-rows" {
            opts.max_rows = it.next().and_then(|n| n.replace(['_', '.'], "").parse().ok()).unwrap_or(opts.max_rows);
        } else {
            files.push(PathBuf::from(a));
        }
    }
    for path in files {
        let started = std::time::Instant::now();
        println!("══ {} {}", path.display(), "═".repeat(60usize.saturating_sub(path.display().to_string().len())));
        match data::open_blocking(&path) {
            Ok(sheets) => {
                let many = sheets.len() > 1;
                for (name, table) in sheets {
                    if many {
                        println!("── planilha {name}");
                    }
                    let report = insights::analyze(&*table, &opts);
                    println!("{}", insights::render_text(&report));
                }
            }
            Err(e) => println!("erro: {e}\n"),
        }
        eprintln!("({} ms com a leitura)", started.elapsed().as_millis());
    }
}

fn main() -> eframe::Result {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a == "--insights") {
        print_insights(&args[1..]);
        return Ok(());
    }
    let files: Vec<PathBuf> = std::env::args_os()
        .skip(1)
        .filter(|a| !a.to_string_lossy().starts_with("-psn"))
        .map(PathBuf::from)
        .collect();

    // Files opened from Finder arrive as an Apple Event, not as arguments.
    #[cfg(target_os = "macos")]
    macos::install_open_handler();

    let ctx = egui::Context::default();
    app::set_global_ctx(ctx.clone());

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("grid")
            .with_app_id("grid")
            .with_inner_size([1200.0, 780.0])
            .with_min_inner_size([560.0, 340.0])
            .with_fullsize_content_view(true)
            .with_titlebar_shown(false)
            .with_title_shown(false)
            .with_drag_and_drop(true)
            // No icon of our own: eframe would put egui's in the Dock over grid.app's.
            .with_icon(egui::IconData::default()),
        ..Default::default()
    };
    eframe::run_native_ext(
        "grid",
        options,
        Some(ctx),
        Box::new(move |cc| Ok(Box::new(app::GridApp::new(cc, files)))),
    )
}
