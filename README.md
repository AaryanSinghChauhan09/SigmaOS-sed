# SigmaOS-sed

Stream editor implementing the core sed language: BRE (default) and ERE
(`-E`) regular expressions, `s///` substitution with `g p w i I <n>`
flags, line addressing (`N`, `$`, `/re/`, `addr1,addr2`, `first~step`),
commands `d D p P n N q Q y a i c r w h H g G x : b t { } =`, `-n`,
`-e`, `-f`, and atomic in-place editing (`-i`).

## Usage

```sh
sigmaos-sed 's/foo/bar/g' file
sigmaos-sed -n '1,5p' file
sigmaos-sed -i 's/old/new/' file
```

See `sigmaos-sed --help`.
