//! CLI interface mirroring Shlink's `bin/cli` command structure (34 subcommands).

pub mod commands;
pub mod error;
pub mod exec;
pub mod io;

pub use commands::{Cli, Commands, ImportSourceArg, OrphanVisitTypeArg, VisitsFormat};
pub use error::{CliError, exit_code_for_error};
pub use exec::{
    execute_command, execute_command_with_io, execute_command_with_output, execute_non_serve,
    execute_with_pool, execute_with_pool_io,
};
pub use io::CliIo;
