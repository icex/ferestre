#!/usr/bin/env python3
"""Asks a real card what Mesa asks it (DRM_IOCTL_AMDGPU_INFO, which changes nothing), and
writes the answers for card-fake: card-info.py OUT <<< "lines 'card-fake: asks ...'"."""
import ctypes
import fcntl
import os
import struct
import sys

seen = {}
for line in sys.stdin:
    if 'card-fake: asks ' in line:
        words = [int(word, 16) for word in line.split('asks ')[1].split()]
        seen[tuple(words)] = 1
fd = os.open('/dev/dri/renderD128', os.O_RDWR | os.O_CLOEXEC)
with open(sys.argv[1], 'ab') as out:
    for words in seen:
        size = words[0]
        assert size <= 2048, size
        answer = ctypes.create_string_buffer(2048)
        ask = struct.pack('<Q6I', ctypes.addressof(answer), *words)
        try:
            fcntl.ioctl(fd, 0x40206445, ask)
            error = 0
        except OSError as problem:
            error = problem.errno
        out.write(ask + struct.pack('<II', error, size) + answer.raw)
        print(words, error)
