//! Native workflows: a named list of steps a person can run, with every run and step kept.
//!
//! - [`definition`]: what a workflow is, and every check made before it is saved;
//! - [`template`]: `{{input.x}}`, `{{steps.id}}` and `{{today}}` inside a step's text;
//! - [`draft`]: a workflow written from a person's words, and everywhere it would send things;
//! - [`runner`]: runs the steps in order through [`runner::Ports`] (the server supplies the model,
//!   the public web, the status check and the feed), with timeouts, retries and cancel;
//! - [`store`]: the SQLite file `workflows.db`.
//!
//! A step's output is always text. No step reads the Diary, the brain, mail or files, and a
//! definition holds no secrets.

pub mod definition;
pub mod draft;
pub mod request;
pub mod runner;
pub mod store;
pub mod template;

pub use definition::{Action, Definition, Invalid};
pub use store::{Store, FILE};
