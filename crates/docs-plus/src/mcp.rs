//! stdio の MCP サーバー（`docs+ mcp`）。

use crate::config::Overrides;
use crate::error::{Error, Result};

/// MCP サーバーを起動する。
pub fn serve(_overrides: Overrides) -> Result<()> {
    Err(Error::internal("MCP サーバーはまだありません"))
}
