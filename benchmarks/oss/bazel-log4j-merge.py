"""Merge the Log4j plugin caches embedded in JARs, in command-line order."""

import sys
import zipfile

from log4j2_plugins_gen import (
    PluginEntry,
    load_cache_files_from_bytes,
    write_cache_file,
)

plugins: dict[str, dict[str, PluginEntry]] = {}
for path in sys.argv[2:]:
    with zipfile.ZipFile(path) as jar:
        data = jar.read(
            "META-INF/org/apache/logging/log4j/core/config/plugins/Log4j2Plugins.dat"
        )
        load_cache_files_from_bytes(data, plugins)
write_cache_file(plugins, sys.argv[1])
