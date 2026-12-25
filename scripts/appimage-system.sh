#!/bin/sh
# In the AppImage under the names of programs of the system, which it starts. The
# AppImage points variables at the libraries it brings, and the system's programs may
# not work with those.
set -f
real=$(readlink -f "$APPDIR")
for name in PATH LD_LIBRARY_PATH XDG_DATA_DIRS GSETTINGS_SCHEMA_DIR GI_TYPELIB_PATH \
  GIO_MODULE_DIR GTK_DATA_PREFIX GTK_EXE_PREFIX GTK_PATH GTK_IM_MODULE_FILE \
  GDK_PIXBUF_MODULE_FILE GST_PLUGIN_SYSTEM_PATH GST_PLUGIN_SYSTEM_PATH_1_0 \
  QT_PLUGIN_PATH PERLLIB PYTHONHOME PYTHONPATH; do
  eval "list=\${$name-}"
  rest=
  IFS=:
  for path in $list; do
    case $path in
      '' | "$APPDIR" | "$APPDIR"/* | "$real" | "$real"/*) ;;
      *) rest=$rest${rest:+:}$path ;;
    esac
  done
  unset IFS
  if [ -n "$rest" ]; then export "$name=$rest"; else unset "$name"; fi
done
unset GTK_THEME PYTHONDONTWRITEBYTECODE
exec "${0##*/}" "$@"
