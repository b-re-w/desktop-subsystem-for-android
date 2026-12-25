// Stands in for system/libvintf/dsa_apex.cpp, which upstream does not have: it takes the place of
// Apex.cpp in the libvintf that servicemanager is linked against (Android.bp, beside it). It is
// never in an image, so nothing here runs.

#include <vintf/Apex.h>

namespace android::vintf::apex {

std::optional<timespec> GetModifiedTime(FileSystem*, PropertyFetcher*) {
    return std::nullopt;
}

status_t GetVendorVintfDirs(FileSystem*, PropertyFetcher*, std::vector<std::string>*,
                            std::string*) {
    return OK;
}

status_t GetOdmVintfDirs(FileSystem*, PropertyFetcher*, std::vector<std::string>*, std::string*) {
    return OK;
}

status_t GetFrameworkVintfDirs(FileSystem*, PropertyFetcher*, std::vector<std::string>*,
                               std::string*) {
    return OK;
}

}  // namespace android::vintf::apex
