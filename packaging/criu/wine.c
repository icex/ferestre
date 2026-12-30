/*
 * What Wine has that CRIU does not know: ntsync's objects, the userfaultfd that
 * watches what a game writes, controllers, the segments of threads that go to
 * 32-bit code, and a clock that has to go on.
 *
 * Built in, as a plugin is: this program is linked statically and loads nothing.
 * Its files are written beside CRIU's sockets, in the folder of --images-dir.
 *
 * SPDX-License-Identifier: GPL-2.0-only
 */
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <stddef.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>
#include <linux/hidraw.h>
#include <linux/input.h>
#include <linux/userfaultfd.h>
#include <sys/ioctl.h>
#include <sys/ptrace.h>
#include <sys/syscall.h>
#include <sys/user.h>

#include "criu-plugin.h"
#include "log.h"
#include "plugin.h"

#undef LOG_PREFIX
#define LOG_PREFIX "wine: "

extern int criu_get_image_dir(void);

/* From linux/ntsync.h of Linux 6.14, which older headers do not have. */
struct ntsync_sem_args {
	unsigned int count, max;
};
struct ntsync_mutex_args {
	unsigned int owner, count;
};
struct ntsync_event_args {
	unsigned int manual, signaled;
};
#define NTSYNC_IOC_CREATE_SEM	_IOW('N', 0x80, struct ntsync_sem_args)
#define NTSYNC_IOC_CREATE_MUTEX _IOW('N', 0x84, struct ntsync_mutex_args)
#define NTSYNC_IOC_MUTEX_KILL	_IOW('N', 0x86, unsigned int)
#define NTSYNC_IOC_CREATE_EVENT _IOW('N', 0x87, struct ntsync_event_args)
#define NTSYNC_IOC_SEM_READ	_IOR('N', 0x8b, struct ntsync_sem_args)
#define NTSYNC_IOC_MUTEX_READ	_IOR('N', 0x8c, struct ntsync_mutex_args)
#define NTSYNC_IOC_EVENT_READ	_IOR('N', 0x8d, struct ntsync_event_args)

/*
 * One open file: an ntsync object (S, E, M, or A for an abandoned mutex), the device (D), a watch (U),
 * or a graphics card or a file of something on it (C), whose state somebody else keeps.
 */
struct object {
	char type;
	unsigned int a, b;
};

struct pad {
	/*
	 * I, or H for the same as raw reports (hidraw), which Wine reads of Xbox and PlayStation ones,
	 * or B for any USB device, which wineusb opens. The name of that is its descriptor.
	 */
	char type;
	struct input_id id;
	char name[128];
	int flags;
};

static int devices, owner = -1, owner_fd = -1;

static int file_of(const char *name, bool write)
{
	return openat(criu_get_image_dir(), name, (write ? O_WRONLY | O_CREAT | O_TRUNC : O_RDONLY) | O_CLOEXEC, 0600);
}

static FILE *open_list(const char *what, int pid, bool write)
{
	char name[64];
	int fd;

	snprintf(name, sizeof(name), "wine-%s-%d.txt", what, pid);
	fd = file_of(name, write);
	return fd < 0 ? NULL : fdopen(fd, write ? "w" : "r");
}

static int put(int id, const void *what, size_t size)
{
	char name[64];
	int fd, ret;

	snprintf(name, sizeof(name), "wine-%x.img", id);
	fd = file_of(name, true);
	if (fd < 0)
		return -1;
	ret = write(fd, what, size) == size ? 0 : -1;
	return close(fd) ? -1 : ret;
}

/* A descriptor of another process of the tree. */
static int take(int pid, int fd)
{
	int p = syscall(SYS_pidfd_open, pid, 0), mine;

	if (p < 0)
		return -1;
	mine = syscall(SYS_pidfd_getfd, p, fd, 0);
	close(p);
	return mine;
}

static bool read_pad(int fd, struct pad *pad)
{
	struct hidraw_devinfo raw;

	if (pad->type == 'B')
		return pread(fd, pad->name, 18, 0) == 18;
	if (pad->type == 'I')
		return !ioctl(fd, EVIOCGID, &pad->id) && ioctl(fd, EVIOCGNAME(127), pad->name) >= 0;
	if (ioctl(fd, HIDIOCGRAWINFO, &raw) || ioctl(fd, HIDIOCGRAWNAME(127), pad->name) < 0)
		return false;
	pad->id = (struct input_id){ .bustype = raw.bustype, .vendor = raw.vendor, .product = raw.product };
	return true;
}

static bool is_same_pad(int fd, const struct pad *pad)
{
	struct pad now = { .type = pad->type };

	return read_pad(fd, &now) && !memcmp(&now.id, &pad->id, sizeof(now.id)) && !memcmp(now.name, pad->name, sizeof(now.name));
}

static const struct {
	char type;
	const char *place;
} pad_places[] = { { 'I', "/dev/input/event" }, { 'H', "/dev/hidraw" }, { 'B', "/dev/bus/usb/" } };

/* What kind of device `name` is, or 0. */
static char pad_type(const char *name)
{
	int i;

	for (i = 0; i < 3; i++)
		if (!strncmp(name, pad_places[i].place, strlen(pad_places[i].place)))
			return pad_places[i].type;
	return 0;
}

static int open_if_same(const char *name, const struct pad *pad)
{
	int fd = open(name, (pad->flags & (O_ACCMODE | O_NONBLOCK)) | O_CLOEXEC);

	if (fd < 0)
		return -1;
	if (is_same_pad(fd, pad)) {
		pr_info("%s is the same device\n", name);
		return fd;
	}
	close(fd);
	return -1;
}

/* The same controller, whatever its number is now; else one that has been unplugged. */
static int open_pad(const struct pad *pad)
{
	int i, k, fd = -1, ends[2];
	char name[64];

	for (i = 0; i < 256 && fd < 0 && pad->type != 'B'; i++) {
		snprintf(name, sizeof(name), "%s%d", pad_places[pad->type == 'H'].place, i);
		fd = open_if_same(name, pad);
	}
	for (i = 1; i < 64 && fd < 0 && pad->type == 'B'; i++) {
		snprintf(name, sizeof(name), "/dev/bus/usb/%03d", i);
		for (k = 1; k < 128 && fd < 0 && !access(name, F_OK); k++) {
			snprintf(name + 16, sizeof(name) - 16, "/%03d", k);
			fd = open_if_same(name, pad);
			name[16] = 0;
		}
	}
	if (fd >= 0)
		return fd;
	pr_info("One of type %c is not there\n", pad->type);
	if (pipe2(ends, O_CLOEXEC | O_NONBLOCK))
		return -1;
	/* Without the other end this one tells who reads, or libusb, that there is no more. */
	i = pad->type == 'B';
	close(ends[!i]);
	return ends[i];
}

static int dump_file(int fd, int id)
{
	struct ntsync_sem_args sem;
	struct ntsync_mutex_args mutex;
	struct ntsync_event_args event;
	struct object it = {};
	char path[64], name[256];
	int len;

	snprintf(path, sizeof(path), "/proc/self/fd/%d", fd);
	len = readlink(path, name, sizeof(name) - 1);
	if (len < 0)
		return -errno;
	name[len] = 0;

	if (!strcmp(name, "/dev/ntsync")) {
		if (devices++) {
			pr_err("More than one ntsync device\n");
			return -1;
		}
		it.type = 'D';
	} else if (pad_type(name)) {
		struct pad pad = { .type = pad_type(name), .flags = fcntl(fd, F_GETFL) };

		/* One that has been unplugged says nothing, and is one of those again. */
		if (!read_pad(fd, &pad))
			pr_info("%s is not there any more\n", name);
		return put(id, &pad, sizeof(pad));
	} else if (!strncmp(name, "/dev/dri/", 9) || !strncmp(name, "/dmabuf:", 8) ||
		   !strcmp(name, "anon_inode:syncobj_file")) {
		/* Also the pictures of its window, and what says when each is drawn. */
		it.type = 'C';
	} else if (!strcmp(name, "anon_inode:[userfaultfd]")) {
		it.type = 'U';
	} else if (!strcmp(name, "anon_inode:ntsync")) {
		if (!ioctl(fd, NTSYNC_IOC_SEM_READ, &sem))
			it = (struct object){ 'S', sem.count, sem.max };
		else if (!ioctl(fd, NTSYNC_IOC_EVENT_READ, &event))
			it = (struct object){ 'E', event.manual, event.signaled };
		else if (!ioctl(fd, NTSYNC_IOC_MUTEX_READ, &mutex))
			it = (struct object){ 'M', mutex.owner, mutex.count };
		else if (errno == EOWNERDEAD)
			it = (struct object){ 'A' };
		else {
			pr_perror("An ntsync object cannot be read");
			return -1;
		}
	} else
		return -ENOTSUP;
	return put(id, &it, sizeof(it));
}
CR_PLUGIN_REGISTER_HOOK(CR_PLUGIN_HOOK__DUMP_EXT_FILE, dump_file)

static int restore_file(int id, bool *retry)
{
	union {
		char type;
		struct object object;
		struct pad pad;
	} it = {};
	struct ntsync_mutex_args mutex;
	char name[64];
	int fd, device;
	ssize_t size;
	bool is_pad;

	*retry = false;
	snprintf(name, sizeof(name), "wine-%x.img", id);
	fd = file_of(name, false);
	if (fd < 0)
		return -ENOTSUP;
	size = read(fd, &it, sizeof(it));
	close(fd);
	is_pad = it.type && strchr("IHB", it.type);
	if (size != (is_pad ? sizeof(it.pad) : sizeof(it.object)))
		return -1;
	if (is_pad)
		return open_pad(&it.pad);

	/* Whoever has the card's state opens that in this one's place. */
	if (it.type == 'C')
		return open("/dev/null", O_RDWR | O_CLOEXEC);

	if (it.type == 'U') {
		struct uffdio_api api = {
			.api = UFFD_API,
			.features = UFFD_FEATURE_WP_ASYNC | UFFD_FEATURE_WP_UNPOPULATED,
		};

		fd = syscall(SYS_userfaultfd, O_CLOEXEC | O_NONBLOCK | UFFD_USER_MODE_ONLY);
		if (fd < 0 || ioctl(fd, UFFDIO_API, &api)) {
			pr_perror("No userfaultfd");
			return -1;
		}
		return fd;
	}

	/* All objects belong to one device, which the first process holds until all are there. */
	device = take(owner, owner_fd);
	if (device < 0) {
		pr_perror("No ntsync device");
		return -1;
	}
	switch (it.type) {
	case 'D':
		return device;
	case 'S':
		fd = ioctl(device, NTSYNC_IOC_CREATE_SEM, &(struct ntsync_sem_args){ it.object.a, it.object.b });
		break;
	case 'E':
		fd = ioctl(device, NTSYNC_IOC_CREATE_EVENT, &(struct ntsync_event_args){ it.object.a, it.object.b });
		break;
	case 'M':
		mutex = (struct ntsync_mutex_args){ it.object.a, it.object.b };
		fd = ioctl(device, NTSYNC_IOC_CREATE_MUTEX, &mutex);
		break;
	case 'A':
		mutex = (struct ntsync_mutex_args){ 1, 1 };
		fd = ioctl(device, NTSYNC_IOC_CREATE_MUTEX, &mutex);
		if (fd >= 0 && ioctl(fd, NTSYNC_IOC_MUTEX_KILL, &mutex.owner))
			fd = -1;
		break;
	default:
		fd = -1;
	}
	if (fd < 0)
		pr_perror("No ntsync object %c %u %u", it.type, it.object.a, it.object.b);
	close(device); /* Its number is wanted for something else. */
	return fd;
}
CR_PLUGIN_REGISTER_HOOK(CR_PLUGIN_HOOK__RESTORE_EXT_FILE, restore_file)

/* CRIU keeps the segments only of 32-bit processes. */
#define SEGMENTS 4
static const long segments[SEGMENTS] = {
	offsetof(struct user_regs_struct, ds),
	offsetof(struct user_regs_struct, es),
	offsetof(struct user_regs_struct, fs),
	offsetof(struct user_regs_struct, gs),
};

static int dump_segments(int pid)
{
	char path[64];
	FILE *out = NULL;
	struct dirent *entry;
	DIR *dir;
	int ret = 0;

	snprintf(path, sizeof(path), "/proc/%d/task", pid);
	dir = opendir(path);
	if (!dir)
		return -1;
	while (!ret && (entry = readdir(dir))) {
		long v[SEGMENTS], any = 0;
		int i, tid = atoi(entry->d_name);

		if (!tid)
			continue;
		errno = 0;
		for (i = 0; i < SEGMENTS; i++)
			any |= v[i] = ptrace(PTRACE_PEEKUSER, tid, segments[i], 0) & 0xffff;
		if (errno)
			ret = -1;
		if (!any || ret)
			continue;
		if (!out && !(out = open_list("segments", pid, true)))
			ret = -1;
		else if (fprintf(out, "%d %lx %lx %lx %lx\n", tid, v[0], v[1], v[2], v[3]) < 0)
			ret = -1;
	}
	closedir(dir);
	if (out && fclose(out))
		ret = -1;
	if (ret)
		pr_err("The segments of %d were not kept\n", pid);
	return ret;
}

static int restore_segments(int pid)
{
	FILE *in = open_list("segments", pid, false);
	int tid, i;
	long v[SEGMENTS];

	if (!in)
		return 0;
	while (fscanf(in, "%d %lx %lx %lx %lx", &tid, &v[0], &v[1], &v[2], &v[3]) == 5) {
		long fs, gs;

		/* Setting a segment changes its base, which is the 64-bit side's. */
		errno = 0;
		fs = ptrace(PTRACE_PEEKUSER, tid, offsetof(struct user_regs_struct, fs_base), 0);
		gs = ptrace(PTRACE_PEEKUSER, tid, offsetof(struct user_regs_struct, gs_base), 0);
		for (i = 0; i < SEGMENTS && !errno; i++)
			ptrace(PTRACE_POKEUSER, tid, segments[i], v[i]);
		if (!errno)
			ptrace(PTRACE_POKEUSER, tid, offsetof(struct user_regs_struct, fs_base), fs);
		if (!errno)
			ptrace(PTRACE_POKEUSER, tid, offsetof(struct user_regs_struct, gs_base), gs);
		if (errno) {
			pr_perror("The segments of %d are not back", tid);
			fclose(in);
			return -1;
		}
	}
	fclose(in);
	return 0;
}

/* The game stands still now: its clock goes on from here. */
static int dump_clock(void)
{
	struct timespec mono, boot;
	int fd = file_of("wine-clock.txt", true), ret;

	clock_gettime(CLOCK_MONOTONIC, &mono);
	clock_gettime(CLOCK_BOOTTIME, &boot);
	if (fd < 0)
		return -1;
	ret = dprintf(fd, "%lld %lld\n", mono.tv_sec * 1000000000LL + mono.tv_nsec,
		      boot.tv_sec * 1000000000LL + boot.tv_nsec);
	close(fd);
	return ret > 0 ? 0 : -1;
}

/* It must not go back: Windows programs do not expect that. */
static int is_clock_right(void)
{
	struct timespec now;
	long long was = 0;
	int fd = file_of("wine-clock.txt", false);
	FILE *in = fd < 0 ? NULL : fdopen(fd, "r");

	if (!in || fscanf(in, "%lld", &was) != 1) {
		pr_err("The clock was not kept\n");
		return -1;
	}
	fclose(in);
	clock_gettime(CLOCK_MONOTONIC, &now);
	was = now.tv_sec * 1000000000LL + now.tv_nsec - was;
	pr_info("The clock is %lld ms ahead\n", was / 1000000);
	return was < 0 ? -1 : 0;
}

/* Which memory is watched for writes. */
static int dump_watch(int pid)
{
	static bool has_clock;
	unsigned long start = 0, end = 0, x, y;
	char line[512], access;
	FILE *in, *out = NULL;
	int ret = 0;

	if (!has_clock && dump_clock())
		return -1;
	has_clock = true;
	if (dump_segments(pid))
		return -1;

	snprintf(line, sizeof(line), "/proc/%d/smaps", pid);
	in = fopen(line, "r");
	if (!in)
		return -1;
	while (!ret && fgets(line, sizeof(line), in)) {
		if (sscanf(line, "%lx-%lx %c", &x, &y, &access) == 3 && strchr("r-", access)) {
			start = x;
			end = y;
		}
		if (strncmp(line, "VmFlags:", 8) || !strstr(line, " uw"))
			continue;
		if (!out && !(out = open_list("watch", pid, true)))
			ret = -1;
		else if (fprintf(out, "%lx %lx\n", start, end) < 0)
			ret = -1;
	}
	fclose(in);
	if (out && fclose(out))
		ret = -1;
	return ret;
}
CR_PLUGIN_REGISTER_HOOK(CR_PLUGIN_HOOK__CHECKPOINT_DEVICES, dump_watch)

static int find_watch(int pid)
{
	char path[64], name[64];
	struct dirent *entry;
	int fd = -1, len;
	DIR *dir;

	snprintf(path, sizeof(path), "/proc/%d/fd", pid);
	dir = opendir(path);
	while (dir && fd < 0 && (entry = readdir(dir))) {
		len = readlinkat(dirfd(dir), entry->d_name, name, sizeof(name) - 1);
		if (len <= 0)
			continue;
		name[len] = 0;
		if (!strcmp(name, "anon_inode:[userfaultfd]"))
			fd = take(pid, atoi(entry->d_name));
	}
	if (dir)
		closedir(dir);
	return fd;
}

/* The last moment before the game goes on. Everything counts as written since the last question. */
static int restore_watch(int pid)
{
	static bool has_clock;
	unsigned long start, end;
	FILE *in;
	int fd, ret = 0;

	if (!has_clock && is_clock_right())
		return -1;
	has_clock = true;
	if (restore_segments(pid))
		return -1;

	in = open_list("watch", pid, false);
	if (!in)
		return 0;
	fd = find_watch(pid);
	while (fd >= 0 && !ret && fscanf(in, "%lx %lx", &start, &end) == 2) {
		struct uffdio_register it = { .range = { start, end - start }, .mode = UFFDIO_REGISTER_MODE_WP };

		ret = ioctl(fd, UFFDIO_REGISTER, &it);
	}
	if (fd < 0 || ret)
		pr_perror("The memory of %d is not watched", pid);
	fclose(in);
	if (fd < 0)
		return -1;
	close(fd);
	return ret;
}
CR_PLUGIN_REGISTER_HOOK(CR_PLUGIN_HOOK__RESUME_DEVICES_LATE, restore_watch)

static int init(int stage)
{
	int fd;

	if (stage != CR_PLUGIN_STAGE__RESTORE)
		return 0;
	fd = open("/dev/ntsync", O_RDWR | O_CLOEXEC);
	if (fd < 0)
		return 0; /* An error only for a game that has one. */
	owner = getpid();
	owner_fd = fcntl(fd, F_DUPFD_CLOEXEC, 700);
	close(fd);
	return 0;
}
CR_PLUGIN_REGISTER("wine", init, cr_plugin_dummy_exit)
