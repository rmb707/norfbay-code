# Agents and helpers

An agent has a name, one job and a check that shows its work was done. Seven come with the app, and people make
their own. They can be called from any thread, work next to whatever runs there, and answer in it under their own name.

| Part | Where |
| --- | --- |
| The jobs, one page each, and what shows them | `crates/nb-core/src/playbooks.rs`, `playbooks/` |
| Calling an agent, and what it is told | `crates/nb-daemon/src/crew.rs` |
| Making one: from a sentence, a file or a suggestion | `crates/nb-daemon/src/making_agents.rs` |
| The copy it works in, and the seal around one that only looks | `crates/nb-daemon/src/helper_copy.rs`, `crates/nb-providers/src/seal.rs` |
| Doing the work, checking it and repairing it | `crates/nb-daemon/src/helper_work.rs` |
| Trying a change with and without it, and measuring it | `crates/nb-daemon/src/failed_first.rs` |
| Pictures and links in an answer | `crates/nb-daemon/src/evidence.rs` |
| What agents learned | `crates/nb-core/src/lessons.rs` |
| What the person wants remembered | `crates/nb-core/src/memory.rs`, `crates/nb-daemon/src/memory_api.rs` |
| The project's rules, and what an agent is told of both | `crates/nb-context/src/rules.rs`, `guidance.rs` |
| What a helper is told of the project | `crates/nb-daemon/src/project_brief.rs` |
| What the agent of a chat is told | `crates/nb-daemon/src/thread_prompt.rs` |

## Memories and rules

Every agent, in a chat or as a helper, is told two more things. Both are in the Insights panel.

**Memories** are kept from one chat to the next, for one project or for all of them. `/remember` saves one at once. A
message such as "always use pnpm" suggests one, and so can an agent. A suggestion reaches nobody until the person
approves it. Only their own corrections can count at once, if they choose that in the settings. Then it takes the place of an older one about the same
thing. That one is forgotten, not deleted: the person sees which it was and can restore it. Secrets are taken out before
anything is saved. What the person said themselves is pinned, and told in every chat as long as there is room. The
others are told when they fit the files or the words of a message, a few at most.

**Rules** are the files a project has already: `.nb/rules/*.md`, `.cursor/rules/*.mdc`, `AGENTS.md`, `CLAUDE.md` and
`.github/copilot-instructions.md`. Those for every file are always told, those with a pattern when a message or the last
steps name such a file. What an agent's own program reads by itself isn't told twice, and a rule that is too long is
named instead of cut.

## Who there is

| Agent | May | What NB Code looks at after each task |
| --- | --- | --- |
| `bugs` | change files | A command that fails on the old code, for the right reason, and passes on the new |
| `build` | change files | A command that passes with the change and not without it |
| `speed` | change files | Several runs with the change and without it, in turns. The gain has to be more than the runs differ by themselves |
| `design` | change files | A picture made during this task |
| `tester` | use a browser and screens | That it used one, and a picture made during this task |
| `scout` | look | That every page it links to was opened, or else files and lines that are there |
| `review` | look | A verdict, and a second agent that tries to disprove each finding |

What can't be shown is asked for once. After that the answer comes with an open mark, and never with a green one. Whoever
makes an agent chooses its check from the same list.

## Calling one

- `/bugs`, `@bugs` or `/spawn bugs` at the start of a message, with the task behind it. Several names start several
  agents. `/spawn` without a name gives the task to `build`.
- `/build is missing from .gitignore` is a sentence about something, and starts nobody.
- A command, prompt or skill of the person comes before an agent of the same name, and so does one that a coding agent
  has told the app about. `@` always means the agent.
- `/agents` shows everyone, and is where they are changed.
- The agent of a chat, and helpers, hand work over with `nb_spawn_subagent` and `agent`. An agent runs on the model the
  person chose for it, or else on that of the thread, and never on another one without a word.
- An agent the person called answers in the thread like anyone else there. One that the agent of the chat called is part of
  that one's work: its answer is a line to open, and the agent of the chat says what came of it.

An agent from the app follows its page as long as nobody changes it, so it gets better with updates. One that was taken out
stays out until the person brings it back.

## Making one

- **From a sentence.** The model of the thread writes the whole agent: name, page, rights and check. It knows the
  project's commands and who is there already. Nothing is saved before the person has read it.
- **From a file.** What Claude Code, Cursor, Codex, OpenCode and Copilot keep as agents is found on this computer and in
  the project, and any such file can be dropped or pasted. An agent can also be saved as one.
- **Tried first.** A draft can be given a real task in the open thread, and is kept from there with one click.
- **Suggested by another agent.** That is always a draft with a note in the thread. Only the person saves, changes or
  deletes agents, because what an agent is told goes for every project.

## What happens to a task

1. **It is told** its page, a short brief of the project, what the thread is about, its last tasks in this project, and
   the one lesson that fits best. Files it reads itself. Where an outsider wrote the files, it hears nothing of the past.
2. **It works** in a copy of the project of its own, which starts with everything in the thread's folder, committed or not.
   - One that changes files leaves them there until the person adds them. "Add to this thread" makes a merge commit, or,
     next to changes that aren't committed yet, adds the work to them. Where both changed the same lines, nothing is
     added. Two that are added at once wait for each other.
   - The agent of the chat can add the work of one it called itself (`nb_merge_subagent`), into the folder of its own chat
     and never where it is to change nothing. What the person called for, only the person adds. Where the project asks
     first, NB Code asks for each helper anew: it names the helper and its files, and says when it was stopped, couldn't
     finish or failed a check. Git starts no hooks for such a merge, because a hook can be a file that the helper has just
     changed. They do run when the person clicks.
   - One that only looks can build and try things. Its copy is thrown away, and on a Mac the system refuses everything it
     runs to write to the project or to its Git folder. On Linux and Windows it only has the copy and the rules for its tools.
     None of them stops it from using the network.
   - Without Git, or before the first commit, there is no copy. Then one agent at a time writes in the folder, the agent
     of the thread waits, and the answer says so.
3. **NB Code checks the work**, not the agent: the project's tests or type check, whether the places it names exist, and
   what the table above says. A command that would need the person's yes in this project isn't run, and the answer says so.
   Where an outsider wrote the files, the type check isn't run either, because it runs what the project brings along. The
   answer names the action to run once in the chat to allow it. That yes counts for the copies of all agents called there,
   until the command changes.
   The old code gets ten times as long as the new one took, at least two minutes, because a fault can be that it never ends.
4. **It repairs** what failed, in the same conversation, up to twice. When the same thing fails again it stops, and the
   failure stays visible.
5. **A second agent looks once**: it reads a change of twelve lines or more, or tries to disprove the findings of
   `review`. It knows the task and the result, and not what the first one thought. In the copy it can try what it suspects,
   and it goes through what the README, the docs and the comments promise about the code that was touched. After a fix by
   `bugs`, a promise that was broken before counts too, because the same fault is often in more than one place. After other
   work only what the change brings in counts. What it found goes back to the agent, which fixes what is real, and stands with
   the answer. A finding of `review` falls when it isn't true or when the docs or types rule it out, and one about a change
   also when it was so before.
6. **It learns** only when a check has shown that its work holds, only about files that are there, and never in a copy of
   an outsider's pull request. A lesson that misled twice, and more often than it helped, is forgotten. People see all
   lessons and can take them away.

One measurement gets 15 minutes and steps 3 to 5 together get an hour. After that they are ended, and the answer says so. An
agent that is asked something about its work and changes nothing isn't checked again, unless a check or the second look
didn't get to run or to finish.

When an agent is stopped, or the app closes, what it changed so far can still be added or discarded. What NB Code had put
aside for a check comes back first, and what the second agent tried goes. The copy goes with its thread. Stopped by hand, it
also keeps what it said and the steps it took. A call that waited in the queue when the app closed waits there again.

Helpers without a name get the page of the job that fits their role, and the checks from step 3 without the table. The agent
that asked for them reads what they say.

## Whether it helps

The same words with the agent and without it, on made-up projects with hidden answers. Claude Haiku 5.5 at medium effort,
December 2026. Three runs of each, and nine of `bugs`. The usual time is that of the run in the middle. We measured this
ourselves, and the made-up projects aren't in this repository.

| Agent | What it was given | With the agent | Without it | Usual time |
| --- | --- | --- | --- | --- |
| `bugs` | 10 faults, one sentence each | 72 of 90 solved | 17 of 30 | 56 to 80 s, 22 s without |
| `review` | 22 changes: 17 with 39 planted faults, 5 without | 108 of 117 faults, all of them in 42 of 51 reviews | 94 of 117, all of them in 30 of 51 | 61 s, 23 s without |
| `build` | 6 features in a project with rules | 16 of 18 solved | 13 of 18 | 157 s, 65 s without |
| `speed` | 8 things that are slow | 24 of 24 solved, each with a proven gain | 24 of 24 solved | 173 s, 74 s without |

What the agents could have been fitted to:

- `bugs` was improved on ten other faults. The ten in the table were written after that, and the version before solved 13 of
  30 of them.
- The page of `review` was written with 17 of its 22 changes at hand, 13 with faults and 4 without. On the other five it
  found 27 of 27 faults, the plain way 20. A few faults more or less are chance: with almost the same words it once found 111 in
  all.
- `build` and `speed` were improved on the tasks in the table. With the words before, `build` solved 14 of 18.

What the figures say:

- **`bugs` and `review` find more.** Both ways of reviewing name things that aren't faults, 23 times in 66 reviews with
  the agent and 34 times without. And both are too strict: of 15 reviews of a change without a planted fault, 4 with the
  agent and 7 without called it ready.
- **`build` and `speed` don't solve clearly more.** Three more of 18 can be chance. A series with eight small features was
  ended after 23 of 48 runs, because it told nothing: the plain way had solved 12 of 12 and `build` 10 of 11. What the two add
  is that the app has seen it: a command that needs the change, and numbers for the gain. For a small thing, just ask.
- **They cost more**: two to four times as long, and two to four times as much written.
- **Green means "shown to do this", not "nothing is left".** In 89 of the 90 runs of `bugs` every check was green, and in 18 of
  these a hidden test still failed.
- `/spawn`, a helper without a name, solved 17 of the 30 faults, like the plain way. `design`, `tester` and `scout` have not
  been measured. With a stronger model or a real project the gap can be another.

## Why it works like this

Results of papers and of teams that measured it. Many effects are a few points, on other models and projects than yours.

**A test that failed first, run by the app.** Tests made to fail before and pass after the change:
[69.4 instead of 61.4% solved](https://arxiv.org/abs/2607.19843). Showing agents which tests a change touches cut broken
tests [from 6.08 to 1.82%, while only telling them to test first made it worse, 9.94%](https://arxiv.org/abs/2603.17973).
Agents that passed a test of their own still [failed the real ones in 17 to 26% of cases](https://arxiv.org/abs/2506.08311),
and [asking for more tests changed nothing](https://arxiv.org/abs/2602.07900). So the app runs the command, on both versions.

**A reader who starts fresh, and findings that have to survive.** A filter that may only delete findings raised precision
[from 7–16 to 25–38%](https://arxiv.org/abs/2608.09290). Reviewers got [worse with more context given up front](https://arxiv.org/abs/2603.26130),
and [better when they could open and run the project](https://alignment.openai.com/scaling-code-verification/).
[Cognition](https://cognition.com/blog/multi-agents-working) found the same for a reader that doesn't share the writer's
conversation.

**One writer for each task.** Over 260 setups, several agents on one change were [2 to 15% worse on real repositories](https://arxiv.org/abs/2512.08296),
and most failures of such teams were [unclear tasks and hand-overs](https://arxiv.org/abs/2503.13657). For research, where
the parts don't touch, [many agents did 90% better at about 15 times the tokens](https://www.anthropic.com/engineering/multi-agent-research-system).

**One page, always told, written by people.** Focused pages gave [+16.6 points, exhaustive ones +0.7, and ones that
models wrote for themselves −8 to −11.5](https://arxiv.org/abs/2602.12670). Pages an agent may open were [left closed in
56% of runs](https://vercel.com/blog/agents-md-outperforms-skills-in-our-agent-evals), and [92 of 98 public ones changed
nothing](https://arxiv.org/abs/2603.15401). So each job has one page, and people can change it. A page that a model wrote
from a sentence is a beginning to read and to try, and not better because a model wrote it.

**One lesson at most, in a fixed form, from work that was checked.** Lessons with a condition and a fix helped a little,
[27.6 instead of 24.9% (p = 0.22) and 17% cheaper; plain summaries didn't, and the strongest models lost 2 to 9 points](https://arxiv.org/abs/2610.27377).
Rewriting all of a memory [wears it away](https://arxiv.org/abs/2510.04618), so lessons are added and dropped one by one.
Because the gain is small and not certain, every agent has a switch for it.

**A brief instead of a tour.** Context files that a model wrote about a project cost [20 to 23% more without a gain](https://arxiv.org/abs/2602.11988),
and code loaded up front [33 to 42% more](https://arxiv.org/abs/2611.22238). Short files that people wrote
[do help](https://arxiv.org/abs/2601.20404), so the brief points to those and to the project's commands.

**Someone who uses it.** `tester` works in the running app, because [agents that only read their own code call it
finished too early](https://www.anthropic.com/engineering/harness-design-long-running-apps).

Left out: an agent that looks over its own work with nothing new to go by, which
[doesn't help](https://arxiv.org/abs/2310.01798), and several tries with a pick of the best, which
[does](https://arxiv.org/abs/2504.07164) but multiplies the cost.
