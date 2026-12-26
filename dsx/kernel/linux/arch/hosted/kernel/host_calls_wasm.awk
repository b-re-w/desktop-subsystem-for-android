# SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
#
# The calls of the host's table (asm/host_table.h), one line for each:
#
#   HOSTED_CALL(what it returns, its name, (what it takes), its attributes)
#
# The header is generated with each call on a line of its own. It fails on a line that looks like
# a call and is not read, so that none is left out without a word.

# What a comment says is no call.
/^\t \*/ { next }

/\(\*/ {
	line = $0
	sub(/^\t/, "", line)
	at = index(line, "(*")
	type = substr(line, 1, at - 1)
	rest = substr(line, at + 2)
	at = index(rest, ")(")
	name = substr(rest, 1, at - 1)
	rest = substr(rest, at + 1)
	attributes = ""
	if (match(rest, / __attribute__\(\([a-z]+\)\);$/)) {
		attributes = substr(rest, RSTART + 1, RLENGTH - 2)
		rest = substr(rest, 1, RSTART - 1) ";"
	}
	if (name !~ /^[a-z_0-9]+$/ || rest !~ /^\(.*\);$/) {
		print FILENAME ":" FNR ": not a call I can read: " $0 > "/dev/stderr"
		exit 1
	}
	print "HOSTED_CALL(" type ", " name ", " substr(rest, 1, length(rest) - 1) ", " attributes ")"
	calls++
}

END {
	if (!calls) {
		print FILENAME ": no call found" > "/dev/stderr"
		exit 1
	}
}
