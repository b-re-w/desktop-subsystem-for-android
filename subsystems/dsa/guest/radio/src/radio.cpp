// Copyright 2026 The DSA Authors
// SPDX-License-Identifier: Apache-2.0

#include "radio.h"

#include <utility>

#include "log.h"

namespace dsa::radio {

namespace {

constexpr auto kUnsolicited = hal::RadioIndicationType::UNSOLICITED;

// Android's word for how a message ended. None of these makes Android send it again by itself, as
// SMS_SEND_FAIL_RETRY would.
hal::RadioError errorOf(const SendEnd& end) {
    switch (end.outcome) {
        case Outcome::Sent:
            return hal::RadioError::NONE;
        case Outcome::Refused:
            return hal::RadioError::OPERATION_NOT_ALLOWED;
        case Outcome::NoService:
            return hal::RadioError::NETWORK_NOT_READY;
        case Outcome::Malformed:
            return hal::RadioError::INVALID_SMS_FORMAT;
        case Outcome::Failed:
            break;
    }
    return end.cause ? hal::RadioError::NETWORK_REJECT : hal::RadioError::MODEM_ERR;
}

}  // namespace

hal::RadioResponseInfo answer(int32_t serial, hal::RadioError error) {
    hal::RadioResponseInfo info;
    info.type = hal::RadioResponseType::SOLICITED;
    info.serial = serial;
    info.error = error;
    return info;
}

void Radio::hostFrame(const std::vector<uint8_t>& frame) {
    HostMessage said = decodeHostMessage(frame.data(), frame.size());
    if (said.kind != HostMessage::Kind::None) {
        perform([&said](Session& session) { return session.fromHost(std::move(said)); });
    }
}

void Radio::channelConnected() {
    perform([](Session& session) { return session.connected(); });
}

View Radio::viewLocked() const {
    View view;
    view.modem = mSession.modem();
    view.files = mFiles;
    view.powered = mSession.powered();
    view.inService = mSession.inService();
    return view;
}

View Radio::view() const {
    const std::lock_guard<std::mutex> lock(mLock);
    return viewLocked();
}

bool Radio::perform(const std::function<Actions(Session&)>& call) {
    const std::lock_guard<std::mutex> lock(mLock);
    const View before = viewLocked();
    Actions actions = call(mSession);
    if (actions.toHost && !mSend(*actions.toHost)) {
        for (SendEnd& end : mSession.hostUnreachable().ended) {
            actions.ended.push_back(std::move(end));
        }
    }
    if (actions.modemSaid) {
        mFiles = SimFiles(*mSession.modem());
    }
    if (actions.modemSaid || before.powered != mSession.powered()) {
        tellChanges(before, viewLocked());
    }
    for (const SendEnd& end : actions.ended) {
        hal::messaging::SendSmsResult result;
        result.messageRef = end.reference;
        result.errorCode = end.cause.value_or(-1);
        const hal::RadioResponseInfo info = answer(end.serial, errorOf(end));
        if (end.expectMore) {
            messagingResponse->sendSmsExpectMoreResponse(info, result);
        } else {
            messagingResponse->sendSmsResponse(info, result);
        }
    }
    if (actions.toAndroid) {
        if (actions.toAndroid->statusReport) {
            messagingIndication->newSmsStatusReport(kUnsolicited, actions.toAndroid->pdu);
        } else {
            messagingIndication->newSms(kUnsolicited, actions.toAndroid->pdu);
        }
    }
    return actions.done;
}

void Radio::modemListens() {
    const std::lock_guard<std::mutex> lock(mLock);
    modemIndication->rilConnected(kUnsolicited);
    modemIndication->radioStateChanged(kUnsolicited, radioState(viewLocked()));
}

void Radio::networkListens() {
    const std::lock_guard<std::mutex> lock(mLock);
    const View now = viewLocked();
    if (now.available()) {
        networkIndication->networkStateChanged(kUnsolicited);
        networkIndication->currentSignalStrength(kUnsolicited, signalOf(now));
    }
}

void Radio::tellChanges(const View& before, const View& now) {
    if (radioState(before) != radioState(now)) {
        // Android asks for the SIM and the network itself once the radio is on.
        modemIndication->radioStateChanged(kUnsolicited, radioState(now));
    }
    if (!now.available()) {
        return;
    }
    const Modem none;
    const Modem& was = before.modem ? *before.modem : none;
    const Modem& is = *now.modem;
    const bool otherSim = was.sim != is.sim || was.simId != is.simId;
    if (otherSim) {
        RADIO_LOGI("the host's modem says: %s", is.sim == Sim::Ready    ? "the SIM is ready"
                                                : is.sim == Sim::Locked ? "the SIM waits for its PIN"
                                                                        : "there is no SIM");
        simIndication->simStatusChanged(kUnsolicited);
        configIndication->simSlotsStatusChanged(kUnsolicited, simSlots(now));
    } else if (is.sim == Sim::Ready && (was.subscriber != is.subscriber || !(before.files == now.files))) {
        // The same SIM, and more is known of it: Android reads its files again.
        hal::sim::SimRefreshResult refresh;
        refresh.type = hal::sim::SimRefreshResult::TYPE_SIM_FILE_UPDATE;
        refresh.efId = 0;  // no one file: all of them
        simIndication->simRefresh(kUnsolicited, refresh);
    }
    if (was.deviceId != is.deviceId && !is.deviceId.empty()) {
        modemIndication->onImeiMappingChanged(kUnsolicited, imeiOf(is));
    }
    if (before.inService != now.inService || was.registration != is.registration || was.technology != is.technology ||
        was.network != is.network || was.networkName != is.networkName) {
        networkIndication->networkStateChanged(kUnsolicited);
    }
    if (was.signal != is.signal || was.technology != is.technology || before.powered != now.powered) {
        networkIndication->currentSignalStrength(kUnsolicited, signalOf(now));
    }
}

}  // namespace dsa::radio
