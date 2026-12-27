// Copyright 2026 The DSA Authors
// SPDX-License-Identifier: Apache-2.0
//
// The files of the SIM as Android's telephony reads them, made from what the host says of it. The
// host does not lend the SIM itself, so there are only the files whose contents it knows: the
// SIM's own number (EF_ICCID), the user's telephone number (EF_MSISDN) and how long the home
// network's code is (EF_AD). Every other file is not found, which Android takes for a SIM without
// it. Nothing may be written.

#pragma once

#include <cstdint>
#include <map>
#include <string>
#include <vector>

#include "cellular_messages.h"

namespace dsa::radio {

// The end of a command to the SIM: its status words and, as hexadecimal digits, what it gave.
struct SimAnswer {
    int32_t sw1 = 0;
    int32_t sw2 = 0;
    std::string data;
};

class SimFiles {
   public:
    static constexpr int32_t kIccid = 0x2FE2;
    static constexpr int32_t kMsisdn = 0x6F40;
    static constexpr int32_t kAd = 0x6FAD;

    SimFiles() = default;
    explicit SimFiles(const Modem& modem);

    // One command of TS 51.011 to the file `fileId`.
    SimAnswer command(int32_t command, int32_t fileId, int32_t p1, int32_t p2, int32_t p3) const;

    bool operator==(const SimFiles& other) const { return mFiles == other.mFiles; }

   private:
    std::map<int32_t, std::vector<uint8_t>> mFiles;
};

// Bytes from hexadecimal digits. False when they are not.
bool bytesFromHex(const std::string& hex, std::vector<uint8_t>* bytes);

}  // namespace dsa::radio
