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

