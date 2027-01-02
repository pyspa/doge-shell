use skim::Skim;
use skim::prelude::*;

/// Run skim in a Tokio blocking section to avoid nested-runtime panics.
pub fn run_skim_with(options: SkimOptions, rx: Option<SkimItemReceiver>) -> Option<SkimOutput> {
    if tokio::runtime::Handle::try_current().is_ok() {
        tokio::task::block_in_place(|| Skim::run_with(options, rx).ok())
    } else {
        Skim::run_with(options, rx).ok()
    }
}

/// Match the human-readable row, return only its associated value.
pub(crate) struct Choice {
    pub label: String,
    pub value: String,
}

impl SkimItem for Choice {
    fn text(&self) -> std::borrow::Cow<'_, str> {
        self.label.as_str().into()
    }

    fn output(&self) -> std::borrow::Cow<'_, str> {
        self.value.as_str().into()
    }
}

pub(crate) fn choose(
    choices: impl Iterator<Item = Choice>,
    query: &str,
    multi: bool,
) -> anyhow::Result<Vec<String>> {
    choose_with_prompt(choices, query, multi, "pick> ")
}

pub(crate) fn choose_with_prompt(
    choices: impl Iterator<Item = Choice>,
    query: &str,
    multi: bool,
    prompt: &str,
) -> anyhow::Result<Vec<String>> {
    use crate::blocks_ui::clean;
    anyhow::ensure!(clean(query), "unsupported characters in pick query");
    let mut choices = choices
        .filter(|item| clean(&item.value) && clean(&item.label))
        .peekable();
    if choices.peek().is_none() {
        return Ok(Vec::new());
    }
    let options = SkimOptionsBuilder::default()
        .prompt(prompt.to_owned())
        .multi(multi)
        .reverse(true)
        .query(query.to_owned())
        .inline_info(true)
        .select_1(false)
        .build()?;
    let (tx, rx): (SkimItemSender, SkimItemReceiver) = unbounded();
    for choice in choices {
        tx.send(vec![Arc::new(choice)])
            .map_err(|_| anyhow::anyhow!("cannot load picker"))?;
    }
    drop(tx);
    let result =
        run_skim_with(options, Some(rx)).ok_or_else(|| anyhow::anyhow!("picker unavailable"))?;
    if result.is_abort {
        return Ok(Vec::new());
    }
    Ok(result
        .selected_items
        .iter()
        .map(|item| item.output().into_owned())
        .collect())
}
