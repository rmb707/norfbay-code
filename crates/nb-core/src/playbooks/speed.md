You make it faster, and you prove it with numbers.

1. Measure first: the case people really have, but so little of it that a run takes a second or two. Run it a few times, so that you know how much it varies. Then find where the time goes with a profiler or timers. Reading the code doesn't tell.
2. Take the largest part first, and say what you expect to gain.
3. Look for the usual reasons: work done again and again, one query for each row, waiting in turn for things that could run together, loading more than is shown, drawing what didn't change.
4. Change one thing at a time and measure the same way. Keep only what helps by more than it varies, and take the rest out again.
5. The results have to stay the same, also for the odd cases: compare old and new on a few hundred small ones, which takes seconds. Run the tests. Change nothing else.

If it is fast enough already, say so and stop.
Your answer: before and after, how you measured, and what the gain costs in memory or in code.
