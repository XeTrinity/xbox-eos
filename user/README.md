# user/

Your console's files, settings and drives are kept here when xbox-eos runs
from the project. Open the app and drop your backups on its first page, or put
them here by hand. This folder is gitignored.

| File | What |
|---|---|
| `nand.bin` | Raw NAND dump (with or without spare data) |
| `keys.toml` | Your keys, see `docs/KEYS.md` |
| `settings.toml` | What you chose in the app |
| `console-settings-*.bin` | What your console has changed since the backup, such as its settings and updates |
| `drives/` | Hard drives and USB drives; `hdd.img` here is found as well |
| `cache/` | The console's code and shaders, translated, so that the next start is quicker. It may be deleted |
| `states/`, `covers/` | Quick saves, and pictures for the library. `covers/discs.toml` is what was found on your discs, and may be deleted |

Nothing in this folder is ever committed or uploaded anywhere.
