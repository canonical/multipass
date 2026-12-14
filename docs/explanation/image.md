(explanation-image)=
# Image

> See also: [`images`](/reference/command-line-interface/images), [`launch`](/reference/command-line-interface/launch)

Multipass uses **images** (short for [disk images](https://en.wikipedia.org/wiki/Disk_image) or [system images](https://en.wikipedia.org/wiki/System_image)) tuned for cloud usage to spin up VMs.

You can use `multipass images` to view a list of the available images. These images are obtained from different sources, such as:
* Ubuntu Cloud Images: https://cloud-images.ubuntu.com/
* Ubuntu CD Images: https://cdimages.ubuntu.com/

and more.

You can also launch images from a file or URL, as long as they provide the tools required to deploy a cloud. The key requirements are:
* cloud-init
* SSH

For more information on the system requirements for a particular image, refer to official documentation (for example: [Ubuntu Core system requirements](https://ubuntu.com/core/docs/system-requirements)).

(explanation-image-aliases)=
## Image aliases

You can launch an image using its version number or an alias. For example, `multipass launch 26.04` and `multipass launch resolute` launch the same image.

Some aliases, such as `lts` and `devel`, change as new Ubuntu releases become available.

Common Ubuntu image aliases include:
- `default` - the default image on that remote
- `lts` - the latest Long Term Support image
- `ubuntu` - the latest Long Term Support image on the default remote
- `devel` - the latest [development series](https://launchpad.net/ubuntu/devel) image
- `<codename>` - the code name of a [Ubuntu series](https://launchpad.net/ubuntu/+series)
- `<c>` - the first letter of the code name
- `<XX.YY>` - the version number of a series

To see the aliases available on every remote, run `multipass images --all`.
