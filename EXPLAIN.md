# The repeated keys fix, in plain words

Claude Code helped build this.

## What was wrong

drift reads each file into a map from key to row. A key that appears twice is
noted, so the report can warn about it. The notes were kept in a list. Before
adding a key, drift searched the list to see whether it was already there.

A search of a list looks at the entries one by one. With 10 repeated keys that
is nothing. With 100,000 repeated keys, each new one is compared with up to
100,000 others. Twice the keys means about four times the work. This is called
quadratic time.

## The fix

The list became a `HashSet`. A hash set works out where a key belongs from the
key itself, so checking for it takes about the same time however many keys the
set holds. A set also cannot hold a key twice, so the check and the second loop
that merged the two files' lists both went away.

A set has no order. drift already sorted the repeated keys before reporting
them, so the output stayed the same.

## Interview questions

**1. How did you know this was the cause?**
I held the number of rows at 100,000 and changed only the number of different
repeated keys. One key took 0.04 s and 50,000 keys took 9.61 s. The rows and the
repeats were the same, so only the length of the list could explain it.

**2. Why is the list version quadratic?**
The n-th new repeated key is compared with the n-1 before it. Adding those up
gives about n squared over two.

**3. What does a hash set cost instead?**
It takes about the same time per key on average, so the whole pass grows in
line with the number of rows. It uses some more memory than a list. Its worst
case is slow if many keys land in one place, and Rust's default hasher is
seeded at random to make that hard to arrange.

**4. How do you know the output did not change?**
I built the old and new versions and gave both 20,000 random pairs of files in
five output modes. All 100,000 results matched byte for byte, including exit
codes and error messages.

**5. How do you know that check could fail?**
I planted two bugs in copies of the new code. Ignoring the second file's
repeated keys changed 371 of 5,000 results. Removing the sort changed 715.

**6. How does the test catch the slowdown without being flaky?**
It runs drift on 200,000 rows where every key repeats and stops it after 60
seconds. In a debug build the fixed code took 1.14 s and the old code took
292 s. A slow machine has a lot of room before it fails by mistake.

**7. Why not test the time more tightly?**
Timings on shared CI machines move a lot. A tight limit fails at random, and
people learn to ignore a test that does that. This test is for a change in how
the time grows, not for small slowdowns.

**8. Is anything else in drift quadratic?**
Finding added and removed columns compares every column with every column, and
looking up a column by name searches the header. That grows with the number of
columns, not rows. I have not measured very wide files.
