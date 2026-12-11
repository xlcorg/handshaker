pub mod auth;
pub mod base64;
pub mod bundle;
pub mod catalog;
pub mod collection;
pub mod contract;
pub mod env;
pub mod error;
pub mod history;
pub mod http;
pub mod invoke;
pub mod mcp;
pub mod schema;
pub mod stream;
pub mod target;
pub mod ui_state;
pub mod vars;

pub use auth::AuthCredentialsIpc;
pub use catalog::ServiceCatalogIpc;
pub use contract::{ContractQueryIpc, MethodBundleIpc};
pub use error::IpcError;
pub use invoke::{
    CallOptionsIpc, InvokeOutcomeIpc, SendCtxIpc, SendReportIpc,
};
pub use schema::MessageSchemaIpc;
pub use stream::{AssembleResultIpc, MethodKindIpc, OutboundMessageIpc, StreamEventIpc};
pub use target::GrpcTargetIpc;
