// Copyright 2026 The DSA Authors
// SPDX-License-Identifier: Apache-2.0

#include "sim_files.h"

#include <algorithm>
#include <cstddef>

namespace dsa::radio {

namespace {

constexpr int32_t kReadBinary = 0xB0;
constexpr int32_t kReadRecord = 0xB2;
constexpr int32_t kGetResponse = 0xC0;

// Digits two to an octet, the first in the low half, filled up with F to `octets`. Empty when
// there is none, there are more than fit, or something is not a digit.
std::vector<uint8_t> swappedDigits(const std::string& digits, size_t octets) {
    if (digits.empty() || digits.size() > octets * 2 ||
        !std::all_of(digits.begin(), digits.end(), [](char c) { return c >= '0' && c <= '9'; })) {
        return {};
    }
    std::vector<uint8_t> out(octets, 0xFF);
    for (size_t i = 0; i < digits.size(); i++) {
        const uint8_t digit = static_cast<uint8_t>(digits[i] - '0');
        uint8_t& octet = out[i / 2];
        octet = i % 2 == 0 ? static_cast<uint8_t>((octet & 0xF0) | digit)
                           : static_cast<uint8_t>((octet & 0x0F) | (digit << 4));
    }
    return out;
}

// One record of TS 31.102 4.2.26, with no name.
std::vector<uint8_t> msisdnRecord(const std::string& number) {
    const bool international = !number.empty() && number[0] == '+';
    const std::string digits = international ? number.substr(1) : number;
    const std::vector<uint8_t> coded = swappedDigits(digits, 10);
    if (coded.empty()) {
        return {};
    }
    std::vector<uint8_t> record(14, 0xFF);
    record[0] = static_cast<uint8_t>(1 + (digits.size() + 1) / 2);
    record[1] = international ? 0x91 : 0x81;
    std::copy(coded.begin(), coded.end(), record.begin() + 2);
    return record;
}

// How many digits of the subscriber's identity are the home network's code after the country's.
// Only a SIM on its home network says so: the network's own code is then how it begins.
size_t networkCodeDigits(const Modem& modem) {
    const size_t length = modem.network.size();
    if (modem.registration != Registration::Home || (length != 5 && length != 6) ||
        modem.subscriber.compare(0, length, modem.network) != 0) {
        return 0;
    }
    return length - 3;
}

SimAnswer ended(int32_t status, std::string data = "") { return {status >> 8, status & 0xFF, std::move(data)}; }

std::string hexOf(const uint8_t* bytes, size_t size) {
    static constexpr char kDigits[] = "0123456789ABCDEF";
    std::string hex;
    hex.reserve(size * 2);
    for (size_t i = 0; i < size; i++) {
        hex.push_back(kDigits[bytes[i] >> 4]);
        hex.push_back(kDigits[bytes[i] & 0x0F]);
    }
    return hex;
}

int nibble(char c) {
    if (c >= '0' && c <= '9') return c - '0';
    if (c >= 'a' && c <= 'f') return c - 'a' + 10;
    if (c >= 'A' && c <= 'F') return c - 'A' + 10;
    return -1;
}

}  // namespace

bool bytesFromHex(const std::string& hex, std::vector<uint8_t>* bytes) {
    bytes->clear();
    if (hex.size() % 2 != 0) {
        return false;
    }
    for (size_t i = 0; i < hex.size(); i += 2) {
        const int high = nibble(hex[i]);
        const int low = nibble(hex[i + 1]);
        if (high < 0 || low < 0) {
            return false;
        }
        bytes->push_back(static_cast<uint8_t>(high << 4 | low));
    }
    return true;
}

SimFiles::SimFiles(const Modem& modem) {
    if (modem.sim != Sim::Ready) {
        return;
    }
    const auto add = [this](int32_t id, std::vector<uint8_t> contents) {
        if (!contents.empty()) {
            mFiles[id] = std::move(contents);
        }
    };
    add(kIccid, swappedDigits(modem.simId, 10));
    add(kMsisdn, msisdnRecord(modem.number));
    if (const size_t digits = networkCodeDigits(modem)) {
        add(kAd, {0, 0, 0, static_cast<uint8_t>(digits)});
    }
}

SimAnswer SimFiles::command(int32_t command, int32_t fileId, int32_t p1, int32_t p2, int32_t p3) const {
    if (command != kReadBinary && command != kReadRecord && command != kGetResponse) {
        return ended(0x6A81);  // function not supported
    }
    const auto found = mFiles.find(fileId);
    if (found == mFiles.end()) {
        return ended(0x6A82);  // file not found
    }
    const std::vector<uint8_t>& file = found->second;
    const bool records = fileId == kMsisdn;
    if (command == kGetResponse) {
        // TS 51.011 9.2.1: what the file is like.
        std::vector<uint8_t> about(15, 0);
        about[2] = static_cast<uint8_t>(file.size() >> 8);
        about[3] = static_cast<uint8_t>(file.size());
        about[4] = static_cast<uint8_t>(fileId >> 8);
        about[5] = static_cast<uint8_t>(fileId);
        about[6] = 4;   // an elementary file
        about[12] = 2;  // two octets follow
        about[13] = records ? 1 : 0;
        about[14] = records ? static_cast<uint8_t>(file.size()) : 0;
        return ended(0x9000, hexOf(about.data(), about.size()));
    }
    if (records != (command == kReadRecord)) {
        return ended(0x6981);  // not that kind of file
    }
    size_t from = 0;
    if (records) {
        if (p1 != 1 || p2 != 4) {
            return ended(0x6A83);  // record not found
        }
    } else {
        from = static_cast<size_t>((p1 & 0x7F) << 8 | (p2 & 0xFF));
        if (from >= file.size()) {
            return ended(0x6B00);  // outside the file
        }
    }
    const size_t left = file.size() - from;
    const size_t wanted = p3 == 0 ? left : static_cast<size_t>(p3 & 0xFF);
    if (wanted > left || (records && wanted != left)) {
        return ended(0x6C00 | static_cast<int32_t>(left));  // how much there is
    }
    return ended(0x9000, hexOf(file.data() + from, wanted));
}

}  // namespace dsa::radio
