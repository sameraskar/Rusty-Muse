#!/usr/bin/env bash
# Publishes the text of FILE as GitHub error annotations, which can be read
# through the public check-run annotations API without signing in.
#
# Usage: bash .github/scripts/annotate.sh TITLE FILE
#
# GitHub keeps about 10 error annotations per step and limits the message
# size, so whole lines are packed into at most 8 annotations of up to 3500
# characters each. Workflow command escaping: % becomes %25, CR becomes %0D
# and each line break becomes %0A. TITLE must not contain a comma or colon.
# This script only reports; the calling step decides whether to fail.

set -u

title="$1"
file="$2"

if [ ! -s "$file" ]; then
  echo "::error title=${title}::(no output was captured)"
  exit 0
fi

awk -v title="$title" -v chunk=3500 -v max=8 '
function esc(s) {
  gsub(/%/, "%25", s)
  gsub(/\r/, "%0D", s)
  return s
}
function flush() {
  if (buf != "") {
    n++
    if (n <= max) {
      printf "::error title=%s part %d::%s\n", title, n, buf
    }
    buf = ""
  }
}
{
  line = esc($0)
  if (length(line) > chunk) {
    line = substr(line, 1, chunk)
  }
  if (buf != "" && length(buf) + 3 + length(line) > chunk) {
    flush()
  }
  buf = (buf == "") ? line : buf "%0A" line
}
END {
  flush()
  if (n > max) {
    printf "::error title=%s::%d more parts were cut; see the job log\n", title, n - max
  }
}
' "$file"
