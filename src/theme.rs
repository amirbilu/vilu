//! Colors from the 256-color palette, chosen for a dark terminal.

use ratatui::style::Color;

/// The tab bar's background, and text on the current tab.
pub const BAR: Color = Color::Indexed(236);
pub const INACTIVE_TAB: Color = Color::Indexed(246);
pub const ACTIVE_TAB: Color = Color::Indexed(110);
/// Lines between tabs and between windows.
pub const DIVIDER: Color = Color::Indexed(240);
pub const NEW_TAB: Color = Color::Indexed(114);
/// Added, deleted, untracked and modified files in the list of changes;
/// CHANGES also colours the count.
pub const ADDED: Color = Color::Indexed(114);
pub const DELETED: Color = Color::Indexed(167);
pub const UNTRACKED: Color = Color::Indexed(110);
pub const CHANGES: Color = Color::Indexed(179);
/// Behind a line the original had and one the file has now, side by side.
pub const REMOVED_LINE: Color = Color::Indexed(52);
pub const ADDED_LINE: Color = Color::Indexed(22);
/// Behind the mode's name while lines are being picked.
pub const VISUAL: Color = Color::Indexed(140);
/// Behind what is selected in the main window.
pub const SELECTION: Color = Color::Indexed(60);
