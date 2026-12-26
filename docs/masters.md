# One chat that leads the work

A thread in the mode **Master** hands its work to threads of its own. The person talks to it alone.

1. **The person says what should get done.** The agent splits it and opens a thread for each piece with `nb_thread_create`.
   A thread that an agent opens always belongs to the one it was opened from, in every mode, unless it asks for
   `independent`. The person can also put a thread under a master, or let it stand on its own, in the thread's menu.
2. **The threads work.** They stand under the master in the list, which says in one line whether they need the person,
   work or rest. The panel at the top right of the master's chat has them all.
3. **What they ask comes up in the master's message box**, with the name of the thread. The answer goes to the thread.
4. **The master hears by itself** when a thread is done, has failed, was stopped or ended with a question. It gets that as a
   message, once: at its next step while it works, otherwise in a reply of its own. What it has already read with
   `nb_thread_read` or `nb_thread_wait` it doesn't get again. News of threads that end within four seconds are one
   message. What happened while NB Code was closed comes at the next start.
5. **It tells the person what matters.** Its chat shows the person's messages, its replies, and what it says with
   `nb_tell` while it works. When a message of a thread brings nothing new for the person, its whole reply is `[quiet]`,
   and they see nothing of it. So a result can't get lost: only what an agent marks itself is left out. Its steps, and
   what the threads write to it, show when the person presses the eye.

A quiet reply, and the work of a thread for its leader, leave no unread mark and send no notice. After 80 messages of
its threads without a word of the person, a leader stops and asks for one, so that two agents can't answer each other for
ever. Threads can lead threads, but never in a circle.

The daemon's part is `leading.rs`, the mode's instructions are in `turn_mode.rs` of `nb-core`, and the page's part is `led.ts` and
`LedPanel.tsx`.
