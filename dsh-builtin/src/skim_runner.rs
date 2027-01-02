use anyhow::Context as _;
use skim::Skim;
use skim::prelude::*;

/// Run skim in a Tokio blocking section to avoid nested-runtime panics.
pub(crate) fn run_skim_with(
    options: SkimOptions,
    rx: Option<SkimItemReceiver>,
) -> Option<SkimOutput> {
    if tokio::runtime::Handle::try_current().is_ok() {
        tokio::task::block_in_place(|| Skim::run_with(options, rx).ok())
    } else {
        Skim::run_with(options, rx).ok()
    }
}

/// Single selection with an editable query, even if it initially matches one item.
pub(crate) fn pick_path<T: SkimItem + 'static>(
    paths: impl IntoIterator<Item = T>,
    prompt: &str,
    query: &str,
) -> anyhow::Result<Option<String>> {
    pick_with_preview(paths, prompt, query, false)
}

pub(crate) fn pick_with_preview<T: SkimItem + 'static>(
    paths: impl IntoIterator<Item = T>,
    prompt: &str,
    query: &str,
    preview: bool,
) -> anyhow::Result<Option<String>> {
    let mut builder = SkimOptionsBuilder::default();
    if preview {
        builder.preview(String::new());
    }
    let options = builder
        .prompt(prompt.to_owned())
        .query(query.to_owned())
        .inline_info(true)
        .select_1(false)
        .build()
        .map_err(|err| anyhow::anyhow!("cannot configure path picker: {err}"))?;
    let (tx, rx): (SkimItemSender, SkimItemReceiver) = unbounded();
    for path in paths {
        tx.send(vec![Arc::new(path)])
            .context("cannot load path picker")?;
    }
    drop(tx);

    let result = run_skim_with(options, Some(rx)).context("path picker unavailable")?;
    if result.is_abort {
        return Ok(None);
    }
    Ok(result
        .selected_items
        .first()
        .map(|item| item.output().into_owned()))
}
