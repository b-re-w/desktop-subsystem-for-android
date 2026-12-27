// Copyright 2026 The DSA Authors
// SPDX-License-Identifier: Apache-2.0
//
// The radio HAL's rules, apart from binder: which of the host's messages reach Android and when,
// and what becomes of those Android sends.
//
// - Nothing of the messages crosses before the host said what its modem is like: an earlier one was
//   for the HAL before this one.
// - Android has one message at a time, and gets it again when its telephony starts anew before it
//   answered. It gets none while its radio is off, as in airplane mode.
// - Each message Android sends goes to the host once and ends once. It is never answered with
//   "try again": the message may have gone out, and Android would send it a second time by itself.
//
// Not thread safe: the service holds its own lock around every call.

#pragma once

#include <cstdint>
#include <map>
#include <optional>
#include <string>
#include <vector>

#include "cellular_messages.h"

namespace dsa::radio {

// Android's request to send, answered.
struct SendEnd {
    int32_t serial = 0;
    bool expectMore = false;
    Outcome outcome = Outcome::Failed;
    int32_t reference = 0;
    std::optional<int32_t> cause;
};

// A message for Android, with the service centre's address before it.
struct Arrived {
    std::vector<uint8_t> pdu;
    // It says what became of one Android sent.
    bool statusReport = false;
};

struct Actions {
    std::optional<std::vector<uint8_t>> toHost;
    std::optional<Arrived> toAndroid;
    std::vector<SendEnd> ended;
    // The host said what its modem is like.
    bool modemSaid = false;
    // Whether the call was about something there is.
    bool done = true;
};

class Session {
   public:
    // `firstId` numbers the first message Android sends. Any number does, as long as a HAL that
    // starts again does not begin with the one before it did.
    explicit Session(uint32_t firstId) : mNextId(firstId) {}

    // The control channel is there, or there again. Returns the word that the HAL listens.
    Actions connected();
    Actions fromHost(HostMessage said);
    // The host did not get what the last call returned for it.
    Actions hostUnreachable();

    // Android's telephony is there, or there anew, to take messages.
    Actions androidListens();
    // Android's radio is turned on or off. The host's modem stays as it is.
    Actions power(bool on);
    // Android sends a message: the service centre's address and the message, as hexadecimal digits.
    Actions send(int32_t serial, bool expectMore, const std::string& centre, const std::string& message);
    // Android answered for the message it was handed: it has it, or it has no room for it.
    Actions acknowledge(bool success, bool noRoom);
    // Android has room for messages again.
    Actions room();

    // What the modem was last said to be like. It stays while a host connects again.
    const std::optional<Modem>& modem() const { return mModem; }
    bool powered() const { return mPowered; }
    // On a network, as far as Android is told.
    bool inService() const { return mPowered && mModem && mModem->sim == Sim::Ready && mModem->onNetwork(); }

   private:
    struct Waiting {
        uint32_t id = 0;
        std::vector<uint8_t> pdu;
        bool handed = false;
    };
    struct Sending {
        int32_t serial = 0;
        bool expectMore = false;
    };

    void forgetHost(Actions* actions);
    void handOver(Actions* actions);

    std::optional<Modem> mModem;
    bool mHostSpoke = false;
    bool mAndroidListens = false;
    bool mPowered = true;
    bool mFull = false;
    uint32_t mNextId;
    std::optional<Waiting> mWaiting;
    std::map<uint32_t, Sending> mSending;
};

}  // namespace dsa::radio
