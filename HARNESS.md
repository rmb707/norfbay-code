# What NB Code adds around a model

This is about models NB Code drives itself: local models and API keys. Claude Code, Codex and Cursor bring their own harness.

## Editing by line hash

`read_file` puts a short hash of the content in front of every line: `42:a3f9| let x = 1;`. `anchor_edit` names the first and last line by number and hash. If a line has changed, the edit is refused before the file is touched. Models don't have to repeat the old text, and a wrong space can't put an edit in the wrong place.

## Hiding old tool output

In a long run, the newest four tool results stay complete. Once the older ones add up, each of them over 1,200 characters becomes a one-line note with its size and first line. The model can run the tool again if it needs the text.

## Keeping the cache warm

The prompt goes from what never changes to what always does: role, project notes, code index, git state, then the conversation. Servers can then reuse their work on the first part. Behind a LiteLLM router, NB Code reads which server answered and stays with it, and goes back to the router if that server fails.

## Stopping loops

NB Code remembers each call and whether it failed.

- The same call again, or three errors in a row: the model is told to try something else.
- Three repeated calls in one step, or five errors in a row: the run stops and says why.

## Finishing

A helper is done when its checks pass: a command that ends without an error, a review that says pass, or a change that isn't empty. Saying so isn't enough.

## Choosing a model

With "Frontier Orchestrator", NB Code picks the first agent in your order that is switched on and has quota left. With a local model router, small and bounded work goes to local models first.
