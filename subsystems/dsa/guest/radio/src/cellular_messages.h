// Copyright 2026 The DSA Authors
// SPDX-License-Identifier: Apache-2.0
//
// The radio HAL's end of the control channel's messages about the host's modem. Nothing of what
// is in them (numbers, texts, what names the SIM) is written into a log by anything here.

#pragma once

#include <cstddef>
#include <cstdint>
#include <optional>
#include <string>
#include <vector>

namespace dsa::radio {

enum class Sim { Unknown, Absent, Locked, Ready };
enum class Registration { None, Searching, Denied, Home, Roaming };
enum class Technology { Unknown, Gsm, Umts, Lte, Nr };

// What the host says its modem is like.
struct Modem {
    Sim sim = Sim::Unknown;
    Registration registration = Registration::None;
    Technology technology = Technology::Unknown;
    std::string network;      // MCC and MNC, as digits
    std::string networkName;
    std::optional<int32_t> signal;  // 0 to 31
    std::string simId;        // ICCID
    std::string subscriber;   // IMSI
    std::string number;
    std::string deviceId;     // IMEI

    bool onNetwork() const { return registration == Registration::Home || registration == Registration::Roaming; }
};

// What came of a message an app sent.
enum class Outcome {
    Sent,
    // The host's user keeps programs from the messages.
    Refused,
    NoService,
    Malformed,
    // The modem or the network did not take it, or nobody can say any more.
    Failed,
};

struct HostMessage {
    enum class Kind { None, Gone, State, Received, Sent };
    Kind kind = Kind::None;
    Modem modem;                    // State
    uint32_t id = 0;                // Received, Sent
    std::vector<uint8_t> pdu;       // Received
    Outcome outcome = Outcome::Failed;  // Sent
    int32_t reference = 0;          // Sent
    std::optional<int32_t> cause;   // Sent: why the network did not take it (TP-FCS)
};

// What `frame` says of the modem; Kind::None for every other message.
HostMessage decodeHostMessage(const uint8_t* data, size_t size);

std::vector<uint8_t> encodeListening(bool listening);
std::vector<uint8_t> encodeAcknowledge(uint32_t id, bool hasIt);
std::vector<uint8_t> encodeRoom();
std::vector<uint8_t> encodeSend(uint32_t id, const std::vector<uint8_t>& pdu);

}  // namespace dsa::radio
