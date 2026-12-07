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

Launching an image using its name or its alias gives the same result. For example, `multipass launch 23.10` and `multipass launch mantic` will launch the same image.

The aliases `lts` and `devel` are dynamic, that is, they change the image they alias from time to time, depending on the Ubuntu release.

The available aliases are:
- `default` - the default image on that remote
- `lts` - the latest Long Term Support image
- `devel` - the latest [development series](https://launchpad.net/ubuntu/devel) image (only on `daily:`)
- `<codename>` - the code name of a [Ubuntu series](https://launchpad.net/ubuntu/+series)
- `<c>` - the first letter of the code name
- `<XX.YY>` - the version number of a series
