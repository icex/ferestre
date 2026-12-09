#!/usr/bin/env python3
"""Query the host Vulkan loader for the shared Proton shim.

Standard library only. Probe in a bounded subprocess and close any game
image descriptors before loading graphics drivers.
"""
import ast
import ctypes as C
import os
from pathlib import Path
import sys


U32 = C.c_uint32
PTR = C.c_void_p
VULKAN_1_3 = (1 << 22) | (3 << 12)
VERSION_MASK = ~((1 << 12) - 1)
VK_INCOMPLETE = 5
DEVICE_CPU = 4
# Bundled builds whose requirements were checked. A Proton build date does
# not identify its DXVK version, and older/custom DXVK can need less.
MODERN_DXVK = {
    "6227b633e8d528952873c4c146773663964fcb31",
    "1b94ee227660bbd649a3bbd355454155ef52a60d",
}
RENDERER_KEYS = {"PROTON_USE_WINED3D", "PROTON_USE_WINED3D11"}


# The Vulkan C ABI for the instance and feature queries below. The unneeded
# VkBool32 members of the feature structs are kept as fixed-size arrays.
class ApplicationInfo(C.Structure):
    _fields_ = [
        ("type", U32), ("next", PTR), ("app_name", C.c_char_p),
        ("app_version", U32), ("engine_name", C.c_char_p),
        ("engine_version", U32), ("api_version", U32),
    ]


class InstanceInfo(C.Structure):
    _fields_ = [
        ("type", U32), ("next", PTR), ("flags", U32),
        ("application", C.POINTER(ApplicationInfo)),
        ("layer_count", U32), ("layers", PTR),
        ("extension_count", U32), ("extensions", PTR),
    ]


class Features12(C.Structure):
    _fields_ = [
        ("type", U32), ("next", PTR), ("before_indexing", U32 * 9),
        ("descriptor_indexing", U32), ("before_update_after_bind", U32 * 11),
        ("sampled_image_update_after_bind", U32), ("before_update_unused", U32 * 4),
        ("update_unused_while_pending", U32), ("partially_bound", U32),
        ("variable_descriptor_count", U32), ("runtime_descriptor_array", U32),
        ("remaining", U32 * 17),
    ]


class Features2(C.Structure):
    _fields_ = [("type", U32), ("next", PTR), ("features", U32 * 55)]


def explicit_settings(runtime):
    """Do not execute the runtime's Python settings to check for user choices."""
    try:
        tree = ast.parse((runtime / "user_settings.py").read_text())
    except FileNotFoundError:
        return False
    except (OSError, ValueError, SyntaxError):
        return True
    # Match literal keys, including settings assembled by assignment. If it
    # mentions a renderer setting, leave Proton in charge of evaluating it.
    return any(isinstance(node, ast.Constant) and node.value in RENDERER_KEYS
               for node in ast.walk(tree))


def adapter_selected(env, cwd, executable):
    if any(env.get(key) for key in ("DXVK_FILTER_DEVICE_NAME", "DXVK_FILTER_DEVICE_UUID")):
        return True
    config_path = cwd / (env.get("DXVK_CONFIG_FILE") or "dxvk.conf")
    try:
        with config_path.open(errors="replace") as stream:
            config = stream.read(1024 * 1024).splitlines()
    except OSError:
        config = []
    # Apply the matching executable section. Inline DXVK_CONFIG has its own
    # section state, and overrides the file as it does in DXVK.
    selected = False
    for lines in (config, env.get("DXVK_CONFIG", "").split(";")):
        active = True
        for line in lines:
            line = line.split("#", 1)[0].strip()
            if line.startswith("[") and "]" in line:
                active = line[1:line.rindex("]")] == executable
                continue
            key, sep, value = line.partition("=")
            if active and sep and key.strip() == "dxvk.deviceFilter":
                selected = bool(value.strip().strip('"'))
    return selected


def has_modern_dxvk(runtime):
    try:
        version = (runtime / "files/lib/wine/dxvk/version").read_text().strip().lstrip("+-")
        return version.split()[0] in MODERN_DXVK
    except (OSError, ValueError, IndexError):
        return False


def fallback_reason(devices, selected, modern):
    if not devices:
        return 11  # No Vulkan device
    if not modern or selected:
        return 0
    # DXVK normally ignores CPU adapters when a hardware device exists.
    # Otherwise prefer the chance of hardware OpenGL over software Vulkan.
    hardware = [device for device in devices if device[1] != DEVICE_CPU]
    if not hardware:
        return 13  # Software-only Vulkan
    if not any((api & VERSION_MASK) >= VULKAN_1_3 and supported
               for api, _, supported in hardware):
        return 12  # Modern DXVK baseline not met
    return 0


def query(loader, modern):
    def bind(name, result, *arguments):
        function = getattr(loader, name)
        function.restype = result
        function.argtypes = arguments
        return function

    create = bind("vkCreateInstance", C.c_int32, C.POINTER(InstanceInfo), PTR, C.POINTER(PTR))
    destroy = bind("vkDestroyInstance", None, PTR, PTR)
    enumerate_devices = bind("vkEnumeratePhysicalDevices", C.c_int32, PTR, C.POINTER(U32), C.POINTER(PTR))
    properties = bind("vkGetPhysicalDeviceProperties", None, PTR, PTR)
    queues = bind("vkGetPhysicalDeviceQueueFamilyProperties", None, PTR, C.POINTER(U32), PTR)
    # Loader 1.0 lacks this entry point. Its devices cannot meet the baseline.
    try:
        features = bind("vkGetPhysicalDeviceFeatures2", None, PTR, C.POINTER(Features2))
    except AttributeError:
        features = None

    app = ApplicationInfo(0, None, b"Ferestre", 0, None, 0, VULKAN_1_3 if modern and features else (1 << 22))
    info = InstanceInfo(1, None, 0, C.pointer(app))
    instance = PTR()
    result = create(C.byref(info), None, C.byref(instance))
    if result in (-3, -9):  # VK_ERROR_INITIALIZATION_FAILED / VK_ERROR_INCOMPATIBLE_DRIVER
        return []
    if result != 0:
        raise RuntimeError(f"vkCreateInstance returned {result}")
    try:
        for _ in range(2):
            count = U32()
            if enumerate_devices(instance, C.byref(count), None) != 0 or count.value > 256:
                raise RuntimeError("could not enumerate Vulkan devices")
            if count.value == 0:
                return []
            handles = (PTR * count.value)()
            result = enumerate_devices(instance, C.byref(count), handles)
            if result == 0:
                break
            if result != VK_INCOMPLETE:
                raise RuntimeError(f"vkEnumeratePhysicalDevices returned {result}")
        else:
            raise RuntimeError("Vulkan device list changed while probing")

        if not modern:
            # Existence is enough for runtimes whose DXVK requirements we
            # do not know. No need to ask the driver about its features.
            return handles[:count.value]
        devices = []
        for device in handles[:count.value]:
            # VkPhysicalDeviceProperties starts with apiVersion, driverVersion,
            # vendorID, deviceID, deviceType. Reserve an aligned, oversized
            # buffer for the remainder of this fixed Vulkan 1.0 struct.
            props = (C.c_uint64 * 128)()
            properties(device, C.byref(props))
            api, _, _, _, kind = C.cast(props, C.POINTER(U32))[:5]
            supported = False
            if features and (api & VERSION_MASK) >= VULKAN_1_3:
                v12 = Features12(51)  # VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_2_FEATURES
                core = Features2(1000059000, C.cast(C.pointer(v12), PTR))
                features(device, C.byref(core))
                # This is a minimum check, not a complete DXVK device test.
                supported = all((
                    core.features[40],  # VkPhysicalDeviceFeatures.shaderInt64
                    v12.descriptor_indexing, v12.sampled_image_update_after_bind,
                    v12.update_unused_while_pending, v12.partially_bound,
                    v12.runtime_descriptor_array,
                ))
                if supported:
                    family_count = U32()
                    queues(device, C.byref(family_count), None)
                    if family_count.value > 256:
                        raise RuntimeError("unexpected Vulkan queue family count")
                    # VkQueueFamilyProperties is six uint32_t values; the
                    # first two are the flags and number of queues.
                    families = ((U32 * 6) * family_count.value)()
                    queues(device, C.byref(family_count), C.byref(families))
                    supported = any(flags & 1 and queue_count   # VK_QUEUE_GRAPHICS_BIT
                                    for flags, queue_count, *_ in families[:family_count.value])
            devices.append((api, kind, supported))
        return devices
    finally:
        destroy(instance, None)


def main(runtime, executable):
    if explicit_settings(runtime):
        return 0
    try:
        loader = C.CDLL("libvulkan.so.1")
    except OSError:
        return 10  # Vulkan loader unavailable
    modern = has_modern_dxvk(runtime)
    selected = modern and adapter_selected(os.environ, Path.cwd(), executable)
    return fallback_reason(query(loader, modern and not selected), selected, modern)


if __name__ == "__main__":
    os.closerange(3, os.sysconf("SC_OPEN_MAX"))
    executable = Path(sys.argv[2].replace(chr(92), "/")).name
    raise SystemExit(main(Path(sys.argv[1]), executable))
