(reference-command-line-interface-launch)=
# launch

The `multipass launch` command without any argument will create and start a new instance based on the default image, using a random generated name; for example:

```{terminal}
:prompt: ">"

multipass launch

Launched: relishing-lionfish in zone1
```

You can then shell into an instance by its name:

```{code-block} text
multipass shell relishing-lionfish
```

## Image and resources

The only, optional, positional argument is the image to launch an instance from. See {ref}`images <reference-command-line-interface-images>` for how to find information on the available images.

It's also possible to provide a full `http://` or `https://` URL to the image, or the path to an image file available on the host running `multipassd`. An argument is treated as a path if it contains a path separator or starts with a dot (for example, `./image.img`).

```{caution}
The `file://` prefix is deprecated. Provide the path directly instead, for example `multipass launch ./image.img`.
```

You can change the resources made available to the instance by passing the `--cpus`, `--disk` or `--memory` options, changing the allocated CPU cores, disk space or RAM, respectively.

If you want your instance to have a name of your choice, use the `--name` option. The instance name has to be unique and conform to a specific {ref}`instance name format <reference-instance-name-format>`.

## Customisation and networking

By passing a filename or an URL to `--cloud-init`, you can provide user data to [`cloud-init`](https://cloud-init.io/) to customise the instance on first boot. See [cloud-init documentation](https://cloudinit.readthedocs.io/en/latest/topics/examples.html) for examples.

Use the `--network` option to {ref}`create-an-instance-with-multiple-network-interfaces`.

Passing `--bridged` and `--network bridged` are shortcuts to `--network <name>`, where `<name>` is configured via `multipass set local.bridged-interface`.

By default, Multipass picks an {ref}`availability zone <explanation-availability-zone>` for the instance automatically, cycling through the available zones. Use the `--zone` option to launch the instance into a specific zone instead. See [`multipass zones`](reference-command-line-interface-zones) for a list of the zones known to Multipass and their availability.

## Mounts

You can also mount folders in the instance after it is launched using the  `--mount` option. It can be specified multiple times, with different mount paths. For the syntax and examples, see {ref}`How to share data with an instance <how-to-guides-manage-instances-share-data-with-an-instance>`.

## Timeout

Use the `--timeout` option to change how long Multipass waits for the machine to boot and initialise.

If the timeout expires, the command exits with status `75`. The instance may continue starting in the background. Run `multipass list` to find the instance and check its state. If Multipass timed out while waiting for the instance to initialise, check cloud-init with:

```{code-block} text
multipass exec <vm-name> -- cloud-init status
```

Mounts requested with `--mount` are applied only after the instance starts and initialises. If the timeout message reports that mounts were not performed, apply them manually with `multipass mount`.

---

The full `multipass help launch` output explains the available options:

```{code-block} text
Usage: multipass launch [options] [[<remote:>]<image> | <path> | <url>]
Create and start a new instance.

Options:
  -h, --help                   Displays help on commandline options
  -v, --verbose                Increase logging verbosity. Repeat the 'v' in
                               the short option for more detail. Maximum
                               verbosity is obtained with 4 (or more) v's, i.e.
                               -vvvv.
  -c, --cpus <cpus>            Number of CPUs to allocate.
                               Minimum: 1, default: 1.
  -d, --disk <disk>            Disk space to allocate. Positive integers, in
                               bytes, or decimals, with K, M, G suffix.
                               Minimum: 1G, default: 5G.
  -m, --memory <memory>        Amount of memory to allocate. Positive integers,
                               in bytes, or decimals, with K, M, G suffix.
                               Minimum: 512M, default: 1G.
  -n, --name <name>            Name for the instance. If it is 'primary' (the
                               configured primary instance name), the user's
                               home directory is mounted inside the newly
                               launched instance, in 'Home'.
                               Valid names must consist of letters, numbers, or
                               hyphens, must start with a letter, and must end
                               with an alphanumeric character.
  --cloud-init <file> | <url>  Path or URL to a user-data cloud-init
                               configuration, or '-' for stdin.
  --network <spec>             Add a network interface to the instance, where
                               <spec> is in the "key=value,key=value" format,
                               with the following keys available:
                                name: the network to connect to (required), use
                               the networks command for a list of possible
                               values, or use 'bridged' to use the interface
                               configured via `multipass set
                               local.bridged-network`.
                                mode: auto|manual (default: auto)
                                mac: hardware address (default: random).
                               You can also use a shortcut of "<name>" to mean
                               "name=<name>".
  --bridged                    Adds one `--network bridged` network.
  --zone <zone>                The zone in which to launch the instance.
  --mount <source>:<target>    Mount a local directory inside the instance. If
                               <target> is omitted, the mount point will be
                               under /home/ubuntu/<source-dir>, where
                               <source-dir> is the name of the <source>
                               directory.
  --timeout <timeout>          Maximum time, in seconds, to wait for the
                               command to complete. Note that some background
                               operations may continue beyond that. By default,
                               instance startup and initialization is limited to
                               5 minutes each.

Arguments:
  image                        Optional image to launch. If omitted, then the
                               latest Ubuntu LTS will be used.
                               <remote> can be any of the available remotes
                               returned by ‘multipass images --remotes’. If
                               <remote> is omitted, image will be searched for
                               in one of the default remotes.
                               <image> can be a codename, an alias, a major
                               version, or an alias prefix.
                               <path> is the path to a custom image
                               file on the host running multipassd. It
                               must contain a path separator or start
                               with a dot (e.g. ./image.img).
                               <url> is a custom image URL that is in
                               http:// or https:// format.
```

```{seealso}
{ref}`How to create an instance <how-to-guides-manage-instances-create-an-instance>`, {ref}`Availability zone <explanation-availability-zone>`, {ref}`zones <reference-command-line-interface-zones>`
```
