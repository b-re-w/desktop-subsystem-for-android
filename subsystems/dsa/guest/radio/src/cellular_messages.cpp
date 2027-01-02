// Copyright 2026 The DSA Authors
// SPDX-License-Identifier: Apache-2.0

#include "cellular_messages.h"

#include "envelope.pb.h"

namespace dsa::radio {

namespace v1 = ::dsx::control::v1;

namespace {

std::vector<uint8_t> bytesOf(const v1::Envelope& envelope) {
    const std::string bytes = envelope.SerializeAsString();
    return std::vector<uint8_t>(bytes.begin(), bytes.end());
}

Sim simOf(v1::CellularSim sim) {
    switch (sim) {
        case v1::CELLULAR_SIM_ABSENT:
            return Sim::Absent;
        case v1::CELLULAR_SIM_LOCKED:
            return Sim::Locked;
        case v1::CELLULAR_SIM_READY:
            return Sim::Ready;
        default:
            return Sim::Unknown;
    }
}

Registration registrationOf(v1::CellularRegistration registration) {
    switch (registration) {
        case v1::CELLULAR_REGISTRATION_SEARCHING:
            return Registration::Searching;
        case v1::CELLULAR_REGISTRATION_DENIED:
            return Registration::Denied;
        case v1::CELLULAR_REGISTRATION_HOME:
            return Registration::Home;
        case v1::CELLULAR_REGISTRATION_ROAMING:
            return Registration::Roaming;
        default:
            return Registration::None;
    }
}

Technology technologyOf(v1::CellularTechnology technology) {
    switch (technology) {
        case v1::CELLULAR_TECHNOLOGY_GSM:
            return Technology::Gsm;
        case v1::CELLULAR_TECHNOLOGY_UMTS:
            return Technology::Umts;
        case v1::CELLULAR_TECHNOLOGY_LTE:
            return Technology::Lte;
        case v1::CELLULAR_TECHNOLOGY_NR:
            return Technology::Nr;
        default:
            return Technology::Unknown;
    }
}

Outcome outcomeOf(v1::CellularOutcome outcome) {
    switch (outcome) {
        case v1::CELLULAR_OUTCOME_SENT:
            return Outcome::Sent;
        case v1::CELLULAR_OUTCOME_REFUSED:
            return Outcome::Refused;
        case v1::CELLULAR_OUTCOME_NO_SERVICE:
            return Outcome::NoService;
        case v1::CELLULAR_OUTCOME_MALFORMED:
            return Outcome::Malformed;
        default:
            return Outcome::Failed;
    }
}

}  // namespace

HostMessage decodeHostMessage(const uint8_t* data, size_t size) {
    HostMessage said;
    v1::Envelope envelope;
    if (!envelope.ParseFromArray(data, static_cast<int>(size))) {
        return said;
    }
    if (envelope.has_host_cellular()) {
        const v1::HostCellular& from = envelope.host_cellular();
        if (from.sim() == v1::CELLULAR_SIM_UNSPECIFIED) {
            // Not a host's word: dsa-channeld says so that the host is gone and another there.
            said.kind = HostMessage::Kind::Gone;
            return said;
        }
        said.kind = HostMessage::Kind::State;
        said.modem.sim = simOf(from.sim());
        said.modem.registration = registrationOf(from.registration());
        said.modem.technology = technologyOf(from.technology());
        said.modem.network = from.network();
        said.modem.networkName = from.network_name();
        if (from.has_signal() && from.signal() <= 31) {
            said.modem.signal = static_cast<int32_t>(from.signal());
        }
        said.modem.simId = from.sim_id();
        said.modem.subscriber = from.subscriber();
        said.modem.number = from.number();
        said.modem.deviceId = from.device_id();
    } else if (envelope.has_cellular_received()) {
        const std::string& pdu = envelope.cellular_received().pdu();
        said.kind = HostMessage::Kind::Received;
        said.id = envelope.cellular_received().id();
        said.pdu.assign(pdu.begin(), pdu.end());
    } else if (envelope.has_cellular_sent()) {
        const v1::CellularSent& from = envelope.cellular_sent();
        said.kind = HostMessage::Kind::Sent;
        said.id = from.id();
        said.outcome = outcomeOf(from.outcome());
        said.reference = static_cast<int32_t>(from.reference());
        if (from.has_cause()) {
            said.cause = static_cast<int32_t>(from.cause());
        }
    }
    return said;
}

std::vector<uint8_t> encodeListening(bool listening) {
    v1::Envelope envelope;
    envelope.mutable_cellular_listening()->set_listening(listening);
    return bytesOf(envelope);
}

std::vector<uint8_t> encodeAcknowledge(uint32_t id, bool hasIt) {
    v1::Envelope envelope;
    envelope.mutable_cellular_acknowledge()->set_id(id);
    envelope.mutable_cellular_acknowledge()->set_has_it(hasIt);
    return bytesOf(envelope);
}

std::vector<uint8_t> encodeRoom() {
    v1::Envelope envelope;
    envelope.mutable_cellular_room();
    return bytesOf(envelope);
}

std::vector<uint8_t> encodeSend(uint32_t id, const std::vector<uint8_t>& pdu) {
    v1::Envelope envelope;
    envelope.mutable_cellular_send()->set_id(id);
    envelope.mutable_cellular_send()->set_pdu(pdu.data(), pdu.size());
    return bytesOf(envelope);
}

}  // namespace dsa::radio
