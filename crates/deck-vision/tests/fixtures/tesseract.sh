#!/bin/sh
# Stands in for Tesseract in the tests. What it does depends on the first language.
case "$1" in
--list-langs)
  printf 'List of available languages in "/data/" (6):\neng\ndeu\nfra\nspa\nnld\nosd\n'
  exit 0
  ;;
--version)
  echo "tesseract v5.0.0-stand-in"
  exit 0
  ;;
esac
# Finds what comes after an option.
after() {
  wanted=$1
  shift
  while [ $# -gt 1 ]; do
    [ "$1" = "$wanted" ] && echo "$2"
    shift
  done
}
# A word on a line of its own, with how sure it is.
word() {
  printf '5\t1\t1\t1\t%s\t1\t10\t10\t20\t20\t%s\t%s\n' "$1" "$2" "$3"
}
case "$4" in
ukr*)
  cat >/dev/null
  word 1 90 "$(after --tessdata-dir "$@")"
  ;;
nld*)
  cat >/dev/null
  case "$(after --psm "$@")" in
  6) word 1 41 poor ;;
  3) word 1 90 one && word 2 40 two && word 3 90 three ;;
  esac
  ;;
eng*)
  bytes=$(od -An -tx1 -v | tr -d ' \n')
  kind=other whole=cut
  case "$bytes" in 89504e47*) kind=PNG ;; esac
  case "$bytes" in *49454e44ae426082) whole=whole ;; esac
  n=0
  for word in "$4" "$kind" "$whole" "$OMP_THREAD_LIMIT"; do
    n=$((n + 1))
    printf '5\t1\t1\t1\t1\t%s\t10\t10\t20\t20\t90\t%s\n' "$n" "$word"
  done
  ;;
deu*)
  echo "Warning: not this line" >&2
  echo "Error, something is broken" >&2
  exit 1
  ;;
fra*)
  i=0
  while [ $i -lt 3000 ]; do
    echo "a line that is no word, and about as long as this one"
    echo "a line of warnings that nobody reads, just as long" >&2
    i=$((i + 1))
  done
  cat >/dev/null
  ;;
spa*)
  sleep 60 &
  sleep 60
  ;;
esac
