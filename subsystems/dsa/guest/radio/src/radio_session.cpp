// Copyright 2026 The DSA Authors
// SPDX-License-Identifier: Apache-2.0

#include "radio_session.h"

#include <utility>

#include "sim_files.h"

namespace dsa::radio {

namespace {

// Whether `pdu`, the service centre's address and a message of TS 23.040, is a status report: the
// two lowest bits of the message's first octet say what kind it is.
bool isStatusReport(const std::vector<uint8_t>& pdu) {
    const size_t at = pdu.empty() ? 0 : 1u + pdu[0];
    return at < pdu.size() && (pdu[at] & 0x03) == 0x02;
}

}  // namespace

// Ends what waits for the host: nobody will say any more what came of it.
void Session::forgetHost(Actions* actions) {
    mHostSpoke = false;
    mWaiting.reset();
    mFull = false;
    for (const auto& [id, sending] : mSending) {
        SendEnd end;
        end.serial = sending.serial;
        end.expectMore = sending.expectMore;
        end.outcome = Outcome::Failed;
        actions->ended.push_back(end);
    }
    mSending.clear();
}

void Session::handOver(Actions* actions) {
    if (!mWaiting || mWaiting->handed || !mAndroidListens || !mPowered) {
        return;
    }
    mWaiting->handed = true;
    actions->toAndroid = Arrived{mWaiting->pdu, isStatusReport(mWaiting->pdu)};
}

Actions Session::connected() {
    Actions actions;
    forgetHost(&actions);
    actions.toHost = encodeListening(true);
    return actions;
}

Actions Session::hostUnreachable() {
    Actions actions;
    forgetHost(&actions);
    return actions;
}

Actions Session::fromHost(HostMessage said) {
    Actions actions;
    switch (said.kind) {
        case HostMessage::Kind::None:
            break;
        case HostMessage::Kind::Gone:
            forgetHost(&actions);
            break;
        case HostMessage::Kind::State:
            mHostSpoke = true;
            mModem = std::move(said.modem);
            actions.modemSaid = true;
            break;
        case HostMessage::Kind::Received:
            if (mHostSpoke) {
                mWaiting = Waiting{said.id, std::move(said.pdu), false};
                handOver(&actions);
            }
            break;
        case HostMessage::Kind::Sent: {
            const auto found = mSending.find(said.id);
            if (!mHostSpoke || found == mSending.end()) {
                break;
            }
            SendEnd end;
            end.serial = found->second.serial;
            end.expectMore = found->second.expectMore;
            end.outcome = said.outcome;
            end.reference = said.reference;
            end.cause = said.cause;
            mSending.erase(found);
            actions.ended.push_back(end);
            break;
        }
    }
    return actions;
}

Actions Session::androidListens() {
    Actions actions;
    mAndroidListens = true;
    if (mWaiting) {
        // The telephony before this one had it and did not say what it did with it.
        mWaiting->handed = false;
    }
    handOver(&actions);
    return actions;
}

Actions Session::power(bool on) {
    Actions actions;
    mPowered = on;
    handOver(&actions);
    return actions;
}

Actions Session::send(int32_t serial, bool expectMore, const std::string& centre, const std::string& message) {
    Actions actions;
    SendEnd end;
    end.serial = serial;
    end.expectMore = expectMore;
    std::vector<uint8_t> pdu;
    std::vector<uint8_t> rest;
    const bool centreRead = bytesFromHex(centre, &pdu);
    if (pdu.empty()) {
        // The SIM's own service centre.
        pdu.push_back(0);
    }
    if (!centreRead || pdu.size() != 1u + pdu[0] || !bytesFromHex(message, &rest) || rest.empty()) {
        end.outcome = Outcome::Malformed;
    } else if (!mHostSpoke || !mPowered || !mModem || mModem->sim != Sim::Ready) {
        end.outcome = Outcome::NoService;
    } else {
        pdu.insert(pdu.end(), rest.begin(), rest.end());
        const uint32_t id = mNextId++;
        mSending[id] = Sending{serial, expectMore};
        actions.toHost = encodeSend(id, pdu);
        return actions;
    }
    actions.ended.push_back(end);
    return actions;
}

Actions Session::acknowledge(bool success, bool noRoom) {
    Actions actions;
    if (!mWaiting || !mWaiting->handed) {
        actions.done = false;
        return actions;
    }
    // One that Android cannot use for any other reason is not handed over again: it would be no
    // better the next time, and those after it would wait behind it.
    const bool hasIt = success || !noRoom;
    mFull = !hasIt;
    actions.toHost = encodeAcknowledge(mWaiting->id, hasIt);
    mWaiting.reset();
    return actions;
}

Actions Session::room() {
    Actions actions;
    if (std::exchange(mFull, false)) {
        actions.toHost = encodeRoom();
    }
    return actions;
}

}  // namespace dsa::radio
