---
myst:
  html_meta:
    description: How to uninstall Multipass on Linux, macOS, and Windows, and how to remove instances, images, certificates, keys, and custom storage data.
---

(how-to-guides-uninstall-multipass)=
# Uninstall Multipass

This guide explains how to uninstall Multipass from your system and how to remove its instances, images, settings, certificates, and keys.

## Uninstall

`````{tab-set}

````{tab-item} Linux
:sync: Linux

To uninstall Multipass, run:

```{code-block} text
sudo snap remove multipass
```

Without `--purge`, `snapd` keeps a snapshot of all Multipass data, including instances, images, certificates, and keys, for 31 days.

To uninstall Multipass and immediately remove all of its data without saving a snapshot, run:

```{code-block} text
sudo snap remove --purge multipass
```

````

````{tab-item} macOS
:sync: macOS

To uninstall Multipass, run the uninstall script:

```{code-block} text
sudo sh "/Library/Application Support/com.canonical.multipass/uninstall.sh"
```

The script prompts you to choose whether to also delete your VMs and daemon data.

````

````{tab-item} Windows
:sync: Windows

Uninstall Multipass as you would any other program, through Windows Settings (**Apps** > **Installed apps**) or Control Panel (**Programs and Features**).

The uninstaller prompts you to choose whether to also remove all Multipass instances, settings, and cached data.

````

`````

## What data is removed

When you choose to delete Multipass data, instances, images, settings, certificates, and keys are removed on a best-effort basis.

- **Mounted host folders:** Uninstalling never touches the host folders you mounted into instances. Files that you copied into an instance are deleted with the instance.
- **Custom storage locations:** Data stored in a custom storage location is not removed by the uninstaller and must be deleted manually. See [Configure where Multipass stores external data](how-to-guides-customise-multipass-configure-where-multipass-stores-external-data) for the paths and configuration files to clean up on each platform.
