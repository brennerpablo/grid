<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/logo-dark.svg">
  <img src="docs/assets/logo-light.svg" alt="grid" height="56">
</picture>

**A fast, keyboard-first spreadsheet viewer for macOS.**

![macOS 11+](https://img.shields.io/badge/macOS-11+-6CB2FF?style=flat-square&labelColor=151A22&logo=apple&logoColor=6CB2FF)
![Apple silicon](https://img.shields.io/badge/Apple_silicon-6CB2FF?style=flat-square&labelColor=151A22)
![Opens](https://img.shields.io/badge/opens-CSV,_Excel,_ODS-6CB2FF?style=flat-square&labelColor=151A22)
[![License: MIT](https://img.shields.io/badge/license-MIT-6CB2FF?style=flat-square&labelColor=151A22)](LICENSE)
<br>
![Rust](https://img.shields.io/badge/Rust-151A22?style=flat-square&logo=rust&logoColor=6CB2FF)
![egui](https://img.shields.io/badge/egui-151A22?style=flat-square)

[grid.pbrenner.com](https://grid.pbrenner.com) · [Download](https://github.com/brennerpablo/grid/releases/latest/download/grid.dmg)

</div>

## Why

<table>
  <tr>
    <td align="center" width="33%"><h3>Any size</h3>A 12 GB CSV opens at once, and a billion rows are indexed in about 15 seconds</td>
    <td align="center" width="33%"><h3>Filters like Excel</h3>By condition or by value, with counts, run in the background on every core</td>
    <td align="center" width="33%"><h3>The numbers that matter</h3>Open a file and see its median, its most common value, its biggest gaps and its problems</td>
  </tr>
</table>

grid is Sublime Text for CSV and Excel: it opens spreadsheets fast, moves around them from the keyboard and
answers the first questions you'd ask of a file. It reads, never edits.

> [!NOTE]
> **grid's interface is in Portuguese for now.** This README gives what's on screen in English.

## Features

- Opens CSV, TSV, delimited TXT, XLSX, XLSM, XLSB, XLS and ODS.
- Files of any size: a CSV isn't loaded into memory (see [Huge files](#huge-files)). A billion-row file
  (12 GB) opens at once and is fully indexed in ~15 s.
- Detects the separator (`,` `;` tab `|`) and the encoding (UTF-8, UTF-16, and the Windows-1252 Excel saves).
- Colors by type: numbers in orange, dates in teal, booleans in purple, errors in red.
- A menu on each column to filter and sort, as in Excel: a condition, the list of values with their counts,
  months, a histogram. It runs in the background, on every core.
- Regex search in the background, frozen panes, a row inspector, and the sum and mean of the selection.
- Quick insights: open a file and a strip above the grid shows the numbers that matter (the median, the most
  common value, the biggest gap between groups, the data's problems); a side panel and a Summary page have
  the rest.
- Reloads on its own when the file changes on disk (up to 200 MB; above that, ⌘R).

## Shortcuts

| Key | Action |
| --- | --- |
| ⌘O / drag | open a file |
| ⌘P | go to a column (by its header), a sheet or a tab |
| ⇧⌘P | every command |
| ⌃G or ⌘L | go to a row or a cell (`120`, `C`, `C120`) |
| ⌘F, ⌘G, ⇧⌘G | find, next, previous (⌥⌘C match case, ⌥⌘R regex) |
| ⇧⌘F | filter and sort the cursor's column (the column menu) |
| ⌥⌘F | filter by the cell's value (the right-click menu can also hide it) |
| ⌥⌘↑, ⌥⌘↓ | sort by the column, ascending or descending (again undoes it) |
| ⇧⌘L | clear filters and sorting |
| arrows, ⇧ arrows | move, extend the selection |
| ⌘ arrows | go to the table's edge |
| ⌥ arrows | jump to the edge of the data block |
| Space / double-click | see the whole cell |
| ⌘I | row inspector (header → value) |
| ⌥⌘I, ⇧⌘I, ⌃⌘I | insights: the strip above the grid, the side panel, the file's Summary |
| ⇧⌘H | freeze the rows above and the columns left of the cursor |
| ⌘C | copy the selection (as TSV, so it pastes straight into Excel) |
| ⌘+ ⌘− ⌘0 | font size |
| ⌘W, ⇧⌘T | close a tab, reopen it |
| ⇧⌘] ⇧⌘[, ⌘1–9 | switch tabs |
| ⌥⌘→ ⌥⌘←, ⌃PgDn ⌃PgUp | switch sheets |

Click a header to select columns, drag its edge to change the width and double-click the edge to fit it. The
▾ at the right of a header opens the column menu; a right-click, on a cell or a header, also filters and sorts.

## Filter and sort

The ▾ on a column's header (or ⇧⌘F) opens the column menu, as in Excel and Google Sheets:

- **Sort**: A → Z and Z → A, 0 → 9 for numbers, oldest and newest for dates. Clicking again undoes it.
- **Condition**: pick an operator (contains, starts with, is greater than, is between, after…; the list
  follows the column's type) and type the value. "Contains" (text) and "expression" (numbers and dates)
  take the filter language below.
- **Values**: the column's values, with how many rows have each and a bar of the share, most common first
  (or in alphabetical order). Uncheck the ones you don't want. The list only has the values that pass the
  condition and the other columns' filters. Dates are grouped by month. Number columns with many values show
  a histogram; columns of unique codes (ids) only the condition.
- **Expression**: underneath, the filter in the filter language, to check or copy.

The grid shows the result as you go; Apply (or Return, or a click outside) keeps it and Cancel (or Esc) undoes
it. Counting the values runs in the background, on every core (20 million rows in ~2 s), and the menu can be
used while it does.

Filters on different columns add up (all of them apply). The active filters and the sort sit in a bar above
the grid, in words ("contains “sa”, except Salem", "California +2"); hover to see the expression, click to edit
it in the menu, or click the × to remove it.

The filter language, for "contains" and "expression":

| Type | Keeps the rows whose cell |
| --- | --- |
| `text` | contains the text (case and accents ignored) |
| `!text` | doesn't contain it |
| `=text`, `!=text` | is equal, is different (numbers and dates by value: `=1234.5` matches `1,234.50`) |
| `>1000`, `<=2026-12-31` | is greater, or less or equal (`<` `<=` `>` `>=`), as a number, a date or text |
| `>=10 <=20` | is between the two (conditions separated by a space all apply) |
| `=CA\|=TX` | matches one or the other |
| `=`, `!=` | is empty, isn't empty |
| `/^br-\d+/` | matches the regular expression (`!/…/` negates it) |
| `"a \| b"` | quotes make the value literal |

Dates in the filter language are read as `2026-03-21`, or day first as `21/03/2026` or `21/3/26`, with or
without a time; a date without a time stands for the whole day.

Sorting compares numbers and dates by value, and text in natural order (`item 2` before `item 10`), ignoring
case and accents. Either way, numbers come first, then text, and at the end errors (`#N/A`) and empty cells.
Ties keep the file's order.

The header (the rows frozen at the top) is never filtered or sorted. Rows keep their numbers from the file, in
blue, and ⌃G goes to the row with that number. Find, the selection's sum and ⌘C then only see the visible
rows, in the order shown. If the file changes on disk, the filters are applied again.

In huge files, filtering and sorting wait for the index and scan the file on every core (100 million rows in
~3 s). Sorting keeps one key per row in memory and goes up to 20 million rows: filter before sorting more
than that.

## Huge files

A CSV is mapped into memory (mmap), not read: macOS only brings in from disk the pages you look at, and can
drop them whenever it wants. One pass in the background keeps where one row in every ~4,000 starts (about
2 MB of index per billion rows). To show a row, grid jumps to the mark before it and walks the rest. You can
move around, find and go to a row while it indexes; the status bar shows how far it got. Find and the
selection's sum also stream through the file, and the sum uses every core.

To try it, make a big file (≈12 bytes a row):

```sh
cargo run --release --example bigcsv -- 1_000_000_000 samples/billion.csv
```

## Quick insights

grid reads the table, works out what each column is (a measure, a category, a date, a code…) and puts
together the obvious summaries: median and typical range, counts by group, comparisons, trends over time,
totals that add up or don't, and the list of the file's problems. Nothing to set up. They come in three sizes:

- **Strip** (⌥⌘I): four or five numbers above the grid. It's what opens on its own with a new file.
- **Side panel** (⇧⌘I): every insight, in a tab beside the row inspector (⌘I).
- **Summary** (⌃⌘I): a page in place of the grid, with the big numbers, what stands out, the insights, a card
  per column and the data's quality. Return or Esc go back to the grid.

They're also behind the buttons at the right of the tabs, in the command palette (⇧⌘P), on a right-click on a
column (that column's insights, in the panel) and on the Summary chip in the status bar.

Clicking a bar, a month or a value filters the grid, and the view stays open. With a filter on, the insights
speak only of the visible rows (you can go back to the whole file) and compare the median with the whole
file's. Each problem has a link to an example row; clicking again goes to the next one.

What opens on its own with a new file is set in the strip's options, at the foot of the panel or in the
palette: the strip (the default), the panel, the Summary or nothing. A file with little to say (only names and
emails, say) opens nothing on its own.

Large files first show a sample of 100 thousand rows, with their numbers marked "≈", and count the whole file
in the background (up to 20 million cells; above that, the numbers come from a bigger sample). If the first
row looks like data rather than column names, a note offers to use it as the header anyway.

The engine (`src/insights/`) also runs from the Terminal (see [Command line](#command-line)). The samples in
`samples/insights/` mimic real-world files, with the usual mess (titles above the header, totals in the
middle, groups written only on their first row, broken accents, dates in several formats, codes like -999,
empty system columns…). `make samples` writes them again.

## Command line

```sh
grid orders.csv                          # opens the file in grid
grid --insights orders.csv report.xlsx   # prints each file's insights (every sheet of a workbook), no window
```

`make install` puts the `grid` command on your PATH. With the download, link it yourself:

```sh
ln -s /Applications/grid.app/Contents/MacOS/grid /opt/homebrew/bin/grid
```

## Install

**Download** [grid.dmg](https://github.com/brennerpablo/grid/releases/latest/download/grid.dmg) (Apple silicon,
macOS 11 or newer) and drag grid to Applications. It isn't notarized yet, so the first time macOS blocks it:
open System Settings › Privacy & Security and click **Open Anyway**, or run
`xattr -dr com.apple.quarantine /Applications/grid.app`.

Finder then offers **Open With › grid** on spreadsheets. To always open them with grid: Get Info › Open with ›
grid › Change All.

**From source**, with [Rust](https://rustup.rs) and the Command Line Tools (`xcode-select --install`); no Xcode:

```sh
git clone https://github.com/brennerpablo/grid
cd grid
make install   # builds, installs to /Applications, puts `grid` on your PATH and opens the app
```

<details>
<summary><b>Make targets</b></summary>

| Target | What it does |
|---|---|
| `make install` | Builds `grid.app`, installs it to `/Applications` (`~/Applications` if that isn't writable), links `grid` (in `/opt/homebrew/bin`, `/usr/local/bin` or `~/.local/bin`) and opens it |
| `make app` | Builds `build/grid.app` |
| `make run` | Builds and opens `build/grid.app` |
| `make dmg` | Builds `build/grid.dmg`, the download: the app and a link to Applications (Apple silicon, not notarized) |
| `make build` | `cargo build --release` |
| `make test` | `cargo test --release` |
| `make samples` | Writes the messy example files of `samples/insights/` again |
| `make icon` | Draws the app icon again (`scripts/app-icon.swift` → `assets/grid.icns`) |
| `make clean` | Deletes `build` and `target` |

`cargo run --release -- file.csv` runs grid without building the app.

To uninstall: quit grid, delete `grid.app` (in `/Applications` or `~/Applications`) and the `grid` link (in
`/opt/homebrew/bin`, `/usr/local/bin` or `~/.local/bin`).

</details>

## License

MIT. See [LICENSE](LICENSE).
