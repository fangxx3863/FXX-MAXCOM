//! 每个领域就近声明参数、实现与路由。对外共用一个 MCP 工具表。

mod capture;
mod devices;
mod flash;
mod io;
mod modem;
mod plot;
mod session;

#[cfg(test)]
mod tests;

use super::MaxcomMcp;
use rmcp::handler::server::router::tool::ToolRouter;

impl MaxcomMcp {
    pub(super) fn tool_router() -> ToolRouter<Self> {
        Self::devices_router()
            + Self::session_router()
            + Self::io_router()
            + Self::plot_router()
            + Self::capture_router()
            + Self::flash_router()
            + Self::modem_router()
    }
}
