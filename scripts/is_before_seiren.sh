#!/bin/sh
# Says that the last release is one of before 0.2.0, whose packages have other names, so that there is nothing to try here.
# Fails with any other release. Only for .github/workflows/listings.yml, and can go once 0.2.0 is out.
set -eu
last=$(gh release view --json tagName --jq .tagName)
case $last in
	v0.1.*) ;;
	*) echo "::error::$last does not have the packages." && exit 1 ;;
esac
echo "::notice::Nothing is tried, because $last still has the old name. The release does the same with its own packages."
echo "before=yes" >> "$GITHUB_OUTPUT"
