# Files larger than memory, in plain words

Claude Code helped build this.

## The problem

drift read both files whole and built a table from key to row. That took about
twelve times the size of the files in memory. A pair that did not fit could not
be compared at all.

## The idea

Sort both files by key on disk, then read the two side by side. This is an
external merge sort.

1. Read a file one row at a time. Keep rows until the memory limit is near.
2. Sort those rows by key and write them out. That sorted batch is a run.
3. Repeat to the end of the file. Now there are many runs.
4. Merge them: look at the first row of each run, take the smallest, repeat.
   Only one row from each run is in memory.
5. Every open run needs a read buffer. If there are too many runs for the limit,
   merge them in groups into longer runs first.
6. Walk the two sorted files together. A key on one side only was removed or
   added. A key on both sides is compared field by field.

## The parts that are easy to get wrong

**Repeated keys.** The last row in the file wins. So rows with equal keys must
stay in the order they were read: the sort breaks ties by position, and the
merge takes the earlier run first.

**Keys of several columns.** Joining them with a separator would mix up
`("a,b", "c")` and `("a", "b,c")`. Each part ends with the bytes `0 1`, and a
real zero byte inside a part is written `0 255`. Comparing those bytes gives the
same order as comparing the parts one at a time, so the sort only compares bytes.

**The report.** If every row changed, the report is bigger than the files. Its
lists go to temporary files and are read back while it is printed.

**One row.** A row has to fit in memory. A quote that never closes would make
the rest of the file one field, so a row larger than a sixteenth of the limit is
refused.

**The same rules twice.** Two copies of the rules would drift apart. The CSV
reader now hands out one row at a time, and both modes use it and the same
function to compare two rows.

## Temporary files and a full disk

A temporary file's name is deleted as soon as the file is open. drift can still
write and read it, and the system frees the space when drift stops, however it
stops. Windows cannot do that, so the file is opened with a flag that deletes it
when it closes.

A full disk is an error and exit code 2. The trap is a buffered writer: if it is
only dropped, a failed last write says nothing. Every writer is flushed and
checked before its file is read, and reading a file that is shorter than what
was written is an error too.

## How it was checked

Random pairs of files are compared in memory and then under limits from 1 byte
upward. At 1 byte every row is its own run and two runs are merged at a time, so
a small file goes through every part of the code. Output, error messages and
exit codes must match byte for byte. `scripts/plant_bugs.py` then puts ten bugs
into a copy of the code and requires each one to be caught.

One planted bug was first written too weakly. It ignored the error from storing
an item of the report, and the tests passed. They were right to: the flush that
follows still reported the full disk. The planted bug now ignores both.

## What it costs

Disk space for the sorted runs, and reading and writing every row at least
twice.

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
