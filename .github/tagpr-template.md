chore(release): {{.NextVersion}}

This pull request merges by itself when its checks pass. That releases {{.NextVersion}}: it creates the tag and the GitHub Release, builds the tarballs and updates the Homebrew tap. See [docs/releasing.md](https://github.com/rubenlr/workpot/blob/master/docs/releasing.md).

---
{{.Changelog}}
