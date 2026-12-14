(reference-command-line-interface-transfer)=
# transfer

The `multipass transfer` command copies files between host and instance, without the need of mounting a folder on the instance.

For example, to copy a local file `local_file.txt` to the default home folder of the instance `good-prawn`, use the command:

```{terminal}
:prompt: ">"

multipass transfer local_file.txt good-prawn:.

>
```

Conversely, to copy a file `remote_file.txt` from the default home folder of the `ample-pigeon` instance to the current working folder, use the command:

```{terminal}
:prompt: ">"

multipass transfer ample-pigeon:remote_file.txt .

>
```

## Standard input and output

The source file can be the host standard input, in which case the stream will be written on the destination file on the instance. In the same way, the destination can be the standard output of the host and the source a file on the instance. In both cases, the standard input and output are specified with `-`.

For example, to write text from the host to a file on the instance:

```{terminal}
:prompt: ">"

echo "Hello, world!" | multipass transfer - ample-pigeon:remote_file.txt

>
```

To print the contents of a file from an instance to the host terminal:

```{terminal}
:prompt: ">"

multipass transfer ample-pigeon:remote_file.txt -

Hello, world!
```

## Parent directories

If the target path does not exist, you can use the `--parents` option, that will create any missing parent directories. For example, if you run the command:

```{terminal}
:prompt: ">"

multipass transfer local_file.txt ample-pigeon:non/existent/path/remote_file.txt

[2022-10-11T13:07:25.789] [error] [sftp] remote target does not exist
```

you can use the `--parents` option to create the missing parent folders:

```{terminal}
:prompt: ">"

multipass transfer --parents local_file.txt ample-pigeon:non/existent/path/remote_file.txt

>
```

## Directories

You can also copy an entire directory tree using the `--recursive` option:

```{terminal}
:prompt: ">"

multipass transfer --recursive ample-pigeon:dir .

>
```

```{caution}
Symbolic links are not followed during recursive transfer.
```

## Wildcards

When copying from an instance to the host, source paths can contain `*`, `?`, and character-range
wildcards. Quote the source so that your host shell passes the pattern to Multipass unchanged:

```{terminal}
:prompt: ">"

multipass transfer 'ample-pigeon:logs/*.txt' .

>
```

Wildcard patterns do not match hidden entries unless the pattern component starts with `.` (for
example, `logs/.*.txt`), and a pattern ending in `/` matches directories only. When copying to a
host directory, multiple matches require a directory destination; writing to `-` requires exactly
one match. Wildcards in local source paths are expanded by the host shell as usual. A path that
exists literally is transferred as-is, even if it contains wildcard characters; to match a literal
`[` in a pattern, put it in a character class, as in `logs/a_[[]*].txt`.

---

The full `multipass help transfer` output explains the available options:

```{code-block} text
Usage: multipass transfer [options] <source> [<source> ...] <destination>
Copy files and directories between the host and instances.

Options:
  -h, --help       Displays help on commandline options
  -v, --verbose    Increase logging verbosity. Repeat the 'v' in the short
                   option for more detail. Maximum verbosity is obtained with 4
                   (or more) v's, i.e. -vvvv.
  -r, --recursive  Recursively copy entire directories
  -p, --parents    Make parent directories as needed

Arguments:
  source           One or more paths to transfer, prefixed with <name:> for
                   paths inside the instance, or '-' for stdin
  destination      The destination path, prefixed with <name:> for a path
                   inside the instance, or '-' for stdout
```

```{seealso}
{ref}`How to share data with an instance <how-to-guides-manage-instances-share-data-with-an-instance>`, [`mount`](reference-command-line-interface-mount)
```
