//! 每个领域就近声明参数、实现与路由。对外共用一个 MCP 工具表。

mod capture;
mod devices;
mod exchange;
mod expect;
mod flash;
mod io;
mod modbus;
mod modem;
mod plot;
mod session;

#[cfg(test)]
mod debug_tests;
#[cfg(test)]
mod tests;

use super::MaxcomMcp;
use rmcp::handler::server::router::tool::ToolRouter;

impl MaxcomMcp {
    pub(super) fn tool_router() -> ToolRouter<Self> {
        Self::devices_router()
            + Self::session_router()
            + Self::io_router()
            + Self::expect_router()
            + Self::modbus_router()
            + Self::plot_router()
            + Self::capture_router()
            + Self::flash_router()
            + Self::modem_router()
    }
}
