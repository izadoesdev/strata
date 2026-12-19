#import <AppKit/AppKit.h>

bool strata_icon(const char *key, uint8_t *pixels, int side) {
    @autoreleasepool {
        NSString *name = [NSString stringWithUTF8String:key];
        NSImage *image = [NSImage imageWithSystemSymbolName:name accessibilityDescription:nil];
        if (!image) return false;
        CGColorSpaceRef space = CGColorSpaceCreateDeviceRGB();
        CGContextRef bitmap = CGBitmapContextCreate(pixels, side, side, 8, side * 4, space,
            kCGImageAlphaPremultipliedFirst | kCGBitmapByteOrder32Little);
        CGColorSpaceRelease(space);
        if (!bitmap) return false;
        [NSGraphicsContext saveGraphicsState];
        NSGraphicsContext.currentContext = [NSGraphicsContext graphicsContextWithCGContext:bitmap flipped:NO];
        NSSize size = image.size;
        CGFloat scale = side / MAX(size.width, size.height);
        NSRect rect = NSMakeRect((side - size.width * scale) / 2, (side - size.height * scale) / 2,
                                 size.width * scale, size.height * scale);
        [image drawInRect:rect fromRect:NSZeroRect operation:NSCompositingOperationCopy fraction:1];
        [NSGraphicsContext restoreGraphicsState];
        CGContextRelease(bitmap);
        return true;
    }
}

// GPUI draws into a single Metal view. Keep stable VoiceOver elements for the visible readings.
void strata_readout(const char *value, double x, double y, double width, double height) {
    static NSMutableArray *items;
    static NSUInteger next;
    NSView *view = (NSApp.mainWindow ?: NSApp.windows.firstObject).contentView;
    if (!view) return;
    if (!items) {
        items = [NSMutableArray array];
        view.accessibilityElement = YES;
        view.accessibilityRole = NSAccessibilityGroupRole;
        view.accessibilityLabel = @"Storage";
        view.accessibilityHelp = @"Command O chooses drives. Command R scans again. Command F filters. Command K lists commands. Use arrow keys to select and navigate. Command A selects all. Command Shift G reviews generated files in selected projects. Command period keeps the results so far. Command Delete reviews items for Trash. Command Shift R reveals the selection in Finder.";
    }
    if (!value) {
        if (items.count > next) [items removeObjectsInRange:NSMakeRange(next, items.count - next)];
        if (view.accessibilityChildren.count != next) view.accessibilityChildren = items.copy;
        next = 0;
        return;
    }
    if (items.count == next) {
        [items addObject:[NSAccessibilityElement accessibilityElementWithRole:NSAccessibilityStaticTextRole
                                        frame:NSZeroRect label:nil parent:view]];
    }
    NSAccessibilityElement *item = items[next++];
    item.accessibilityFrameInParentSpace = NSMakeRect(x, NSHeight(view.bounds) - y - height, width, height);
    item.accessibilityValue = [NSString stringWithUTF8String:value];
}

#include <sys/attr.h>
#include <uuid/uuid.h>
#include <pthread/qos.h>
#include <unistd.h>
// On APFS, capacity minus free counts the entire container, including sibling volumes.
uint64_t volume_bytes(const char *path) {
    struct attrlist attrs = { .bitmapcount = ATTR_BIT_MAP_COUNT,
        .commonattr = ATTR_CMN_RETURNED_ATTRS, .volattr = ATTR_VOL_INFO | ATTR_VOL_SPACEUSED };
    struct { uint32_t length; attribute_set_t valid; off_t bytes; } result = {0};
    if (getattrlist(path, &attrs, &result, sizeof result, FSOPT_NOFOLLOW_ANY)
        || !(result.valid.volattr & ATTR_VOL_SPACEUSED) || result.bytes < 0) return UINT64_MAX;
    return (uint64_t)result.bytes;
}

// Exclusive allocation is expensive. Request it only for large files.
uint64_t private_bytes(const char *path) {
    struct attrlist attrs = { .bitmapcount=ATTR_BIT_MAP_COUNT,
        .commonattr=ATTR_CMN_RETURNED_ATTRS, .forkattr=ATTR_CMNEXT_PRIVATESIZE };
    struct { uint32_t length; attribute_set_t valid; uint64_t bytes; } result = {0};
    if (getattrlist(path, &attrs, &result, sizeof result, FSOPT_ATTR_CMN_EXTENDED | FSOPT_NOFOLLOW_ANY)
        || !(result.valid.forkattr & ATTR_CMNEXT_PRIVATESIZE)) return UINT64_MAX;
    return result.bytes;
}

bool file_volume(int fd, uint8_t *uuid) {
    struct attrlist attrs = { .bitmapcount = ATTR_BIT_MAP_COUNT,
        .commonattr = ATTR_CMN_RETURNED_ATTRS, .volattr = ATTR_VOL_INFO | ATTR_VOL_UUID };
    struct { uint32_t length; attribute_set_t valid; uuid_t uuid; } result = {0};
    if (fgetattrlist(fd, &attrs, &result, sizeof result, 0)
        || !(result.valid.volattr & ATTR_VOL_UUID) || uuid_is_null(result.uuid)) return false;
    uuid_copy(uuid, result.uuid);
    return true;
}

bool strata_auto_check(void) {
    return ![NSUserDefaults.standardUserDefaults boolForKey:@"DisableAutoCheck"];
}

void strata_set_auto_check(bool enabled) {
    [NSUserDefaults.standardUserDefaults setBool:!enabled forKey:@"DisableAutoCheck"];
}

void strata_background_worker(void) {
    pthread_set_qos_class_self_np(QOS_CLASS_UTILITY, 0);
}

// A zero generation (including an mmap writer) cannot validate a previous digest.
uint32_t file_generation(int fd) {
    struct attrlist attrs = { .bitmapcount = ATTR_BIT_MAP_COUNT,
        .commonattr = ATTR_CMN_RETURNED_ATTRS | ATTR_CMN_GEN_COUNT };
    struct { uint32_t length; attribute_set_t valid; uint32_t generation; } result = {0};
    if (fgetattrlist(fd, &attrs, &result, sizeof result, FSOPT_ATTR_CMN_EXTENDED)
        || !(result.valid.commonattr & ATTR_CMN_GEN_COUNT)) return 0;
    return result.generation;
}

#include <errno.h>
#include <fcntl.h>
#include <string.h>
#include <sys/stat.h>

bool strata_trash(const char *path, uint32_t dev, uint64_t inode, char *output, size_t capacity) {
    @autoreleasepool {
        int fd = open(path, O_NOFOLLOW_ANY | O_EVTONLY | O_CLOEXEC);
        struct stat info;
        if (fd < 0 || fstat(fd, &info) < 0) {
            strlcpy(output, strerror(errno), capacity);
            if (fd >= 0) close(fd);
            return false;
        }
        bool dir = S_ISDIR(info.st_mode);
        struct attrlist attrs = { .bitmapcount=ATTR_BIT_MAP_COUNT, .dirattr=ATTR_DIR_MOUNTSTATUS };
        struct { uint32_t length, status; } mount = {0};
        if ((uint32_t)info.st_dev != dev || info.st_ino != inode ||
            (!dir && !S_ISREG(info.st_mode)) ||
            (info.st_flags & (SF_NOUNLINK | SF_RESTRICTED | SF_FIRMLINK | SF_DATALESS)) ||
            (dir && (fgetattrlist(fd, &attrs, &mount, sizeof mount, 0) || mount.status))) {
            close(fd);
            strlcpy(output, "This item changed or is protected. Scan again.", capacity);
            return false;
        }
        NSURL *url = [NSURL fileURLWithFileSystemRepresentation:path isDirectory:dir relativeToURL:nil];
        NSURL *destination = nil;
        NSError *error = nil;
        bool moved = url && [NSFileManager.defaultManager trashItemAtURL:url
                                              resultingItemURL:&destination error:&error];
        close(fd);
        if (moved) {
            strlcpy(output, destination.fileSystemRepresentation ?: "", capacity);
        } else {
            strlcpy(output, error.localizedDescription.UTF8String ?: "Unable to move to Trash.", capacity);
        }
        return moved;
    }
}
