//! The inputs of a session: who sent each one, what the user saw, and what the model reads.

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize};
use yuke_ai::Block;

use crate::{InputId, JobId};

/// Who sent an input. It records the sender only. It grants no permission and sets no visibility.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(optional_fields))]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum InputSource {
    /// The user.
    User,
    /// A plugin. The host gives each plugin its name. The inputs of yuke itself use names that start with `host:`.
    Plugin {
        /// The name of the plugin.
        name: String,
        /// The job that the input reports, only when the input is the report of a job.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        job: Option<JobId>,
    },
}

/// What an input is. A client shows a message in the conversation, and a notification as a notice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub enum InputKind {
    /// A message of a person: the text of the user, or a text that a plugin passes on from a person.
    Message,
    /// A notice that no person wrote, for example the end of a job or a request of a hook to go on.
    Notification,
}

/// An accepted input. It holds the blocks that the user saw, and other blocks for the model when they differ. The model
/// reads at least one block. An input with no content is hidden: the user sees nothing, a client shows nothing, and
/// the model reads the model content.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(optional_fields))]
#[serde(rename_all = "camelCase")]
pub struct Input {
    /// Who sent the input.
    source: InputSource,
    /// What the input is.
    kind: InputKind,
    /// The blocks that the user saw. They are empty for a hidden input.
    content: Vec<Block>,
    /// The blocks that the model reads, only when they differ from the content.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    model_content: Option<Vec<Block>>,
}

impl Input {
    /// Make an input of `source` and `kind`. The user and the model see `content`.
    ///
    /// # Errors
    ///
    /// Returns [`InputError::EmptyContent`] when `content` has no block.
    pub fn new(source: InputSource, kind: InputKind, content: Vec<Block>) -> Result<Input, InputError> {
        Input::from_parts(source, kind, content, None)
    }

    /// Make a notification of the plugin `plugin`. The user sees `display`, or nothing when it is `None`. The model
    /// reads `text` in a `system_notification` tag that names the plugin.
    pub fn notification(plugin: &str, display: Option<&str>, text: &str) -> Input {
        // A text can hold the closing tag, for example in a job log, and that tag would end the notice early.
        let text = text.replace("</system_notification>", "</ system_notification>");
        Input {
            source: InputSource::Plugin {
                name: plugin.to_owned(),
                job: None,
            },
            kind: InputKind::Notification,
            content: display.map(Block::user_text).into_iter().collect(),
            model_content: Some(vec![Block::user_text(format!(
                "<system_notification plugin=\"{plugin}\">{text}</system_notification>"
            ))]),
        }
    }

    /// Make the report of the job `job`: a notification of `plugin` whose source names the job.
    pub fn job_report(plugin: &str, job: JobId, display: &str, text: &str) -> Input {
        Input {
            source: InputSource::Plugin {
                name: plugin.to_owned(),
                job: Some(job),
            },
            ..Input::notification(plugin, Some(display), text)
        }
    }

    /// Give the model `model_content` in place of the content. The user still sees the content. The input does not
    /// keep model content that equals the content.
    ///
    /// # Errors
    ///
    /// Returns [`InputError::EmptyModelContent`] when `model_content` has no block.
    pub fn with_model_content(self, model_content: Vec<Block>) -> Result<Input, InputError> {
        Input::from_parts(self.source, self.kind, self.content, Some(model_content))
    }

    // The one place that checks the invariants, for the constructors and for a read.
    fn from_parts(
        source: InputSource,
        kind: InputKind,
        content: Vec<Block>,
        model_content: Option<Vec<Block>>,
    ) -> Result<Input, InputError> {
        if model_content.as_ref().is_some_and(Vec::is_empty) {
            return Err(InputError::EmptyModelContent);
        }
        let model_content = model_content.filter(|blocks| *blocks != content);
        if content.is_empty() && model_content.is_none() {
            return Err(InputError::EmptyContent);
        }
        Ok(Input {
            source,
            kind,
            content,
            model_content,
        })
    }

    /// Who sent the input.
    pub fn source(&self) -> &InputSource {
        &self.source
    }

    /// What the input is.
    pub fn kind(&self) -> InputKind {
        self.kind
    }

    /// The blocks that the user saw. They are empty for a hidden input.
    pub fn content(&self) -> &[Block] {
        &self.content
    }

    /// The blocks that the model reads.
    pub fn model_content(&self) -> &[Block] {
        self.model_content.as_deref().unwrap_or(&self.content)
    }
}

// A read applies the rules of the constructors, so a saved or received input is valid too.
impl<'de> Deserialize<'de> for Input {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Fields {
            source: InputSource,
            kind: InputKind,
            content: Vec<Block>,
            #[serde(default)]
            model_content: Option<Vec<Block>>,
        }

        let fields = Fields::deserialize(deserializer)?;
        Input::from_parts(fields.source, fields.kind, fields.content, fields.model_content)
            .map_err(serde::de::Error::custom)
    }
}

/// Why an input is not valid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputError {
    /// The content has no block.
    EmptyContent,
    /// The model content has no block.
    EmptyModelContent,
}

impl fmt::Display for InputError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::EmptyContent => "the input has no content",
            Self::EmptyModelContent => "the model content of the input has no block",
        })
    }
}

impl std::error::Error for InputError {}

/// An input that no commit consumed.
#[derive(Debug, Clone, PartialEq)]
pub struct PendingInput {
    /// The id that the session gave the input when it accepted it.
    pub id: InputId,
    /// The input.
    pub input: Input,
}

impl PendingInput {
    /// Split the input into its consumed record and the blocks that the model reads.
    pub fn into_consumed(self) -> (ConsumedInput, Vec<Block>) {
        let Input {
            source,
            kind,
            content,
            model_content,
        } = self.input;
        let (display_content, blocks) = match model_content {
            Some(model_content) => (Some(content), model_content),
            None => (None, content),
        };
        let consumed = ConsumedInput {
            id: self.id,
            source,
            kind,
            display_content,
            block_count: blocks.len(),
        };
        (consumed, blocks)
    }
}

/// An input that a commit consumed. The commit starts with the model blocks of its consumed inputs, in input order.
/// This input has the next `blockCount` blocks.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(optional_fields))]
#[serde(rename_all = "camelCase")]
pub struct ConsumedInput {
    /// The id that the session gave the input when it accepted it.
    pub id: InputId,
    /// Who sent the input.
    pub source: InputSource,
    /// What the input is.
    pub kind: InputKind,
    /// The blocks that the user saw, only when they differ from the blocks that the model read. An empty list means
    /// that the user saw nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_content: Option<Vec<Block>>,
    /// The number of blocks of the commit that the model read for this input.
    pub block_count: usize,
}
