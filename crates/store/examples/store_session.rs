//! Call each method of the store once: create a session, add an input, save a commit, and read the session again.
//! A program usually gives the store to a `yuke_agent::Session`, which runs the turns and saves each commit.
#![expect(clippy::print_stdout, reason = "an example prints what the store saved")]

use yuke_agent::{PromptSection, Store};
use yuke_engine::{Commit, CommitDisplay, TurnEnd};
use yuke_protocol::{Input, InputKind, InputSource, ModelReference, PendingInput, SessionId, SessionSettings};
use yuke_store::FileStore;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Open the store in the folder, or create it.
    let folder = std::env::temp_dir().join("yuke-store-example");
    let store = FileStore::open(&folder).await?;
    println!("store: {}", folder.display());

    // Create a session. This process owns the session until `writer` drops.
    let settings = SessionSettings {
        model: ModelReference {
            provider: "minimax".to_owned(),
            model: "MiniMax-M3".to_owned(),
        },
        settings: yuke_ai::RequestSettings::new(),
        folder: std::env::current_dir()?,
    };
    let (opened, writer) = store
        .create_session(
            SessionId::generate(),
            &settings,
            &[PromptSection::new("base", "the prompt")],
            None,
        )
        .await?;
    let id = opened.id;

    // Any caller can add input. The input stays pending until a commit consumes it.
    let input = Input::new(
        InputSource::User,
        InputKind::Message,
        vec![yuke_ai::Block::user_text("hello")],
    )?;
    let input_id = store.accept_input(id, input.clone()).await?;
    println!("pending after accept_input: {}", store.pending(id).await?.len());

    // The writer saves each commit of a turn. This commit starts with the model blocks of the input, and it records
    // the input as consumed. It also ends the turn.
    let (consumed, blocks) = PendingInput { id: input_id, input }.into_consumed();
    let commit = Commit {
        replaced: None,
        blocks: std::borrow::Cow::Owned(blocks),
        answer: None,
        end: Some(TurnEnd::Stopped),
        display: CommitDisplay::default(),
    };
    let event_number = writer.commit(&commit, &[consumed]).await?;
    println!("commit event: {}", event_number.0);
    println!("pending after commit: {}", store.pending(id).await?.len());
    drop(writer);

    // A read takes no lock. It gives the settings, the context, and whether a turn is open.
    let read = store.read_session(id).await?;
    println!("model: {}/{}", read.settings.model.provider, read.settings.model.model);
    println!("context: {:?}", read.context);
    println!("turn open: {}", read.newest_turn.is_open());
    Ok(())
}
