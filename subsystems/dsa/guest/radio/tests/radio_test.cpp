// Copyright 2026 The DSA Authors
// SPDX-License-Identifier: Apache-2.0
//
// The radio HAL's rules: its channel messages against the checked-in protocol vectors, so they stay
// in step with the Rust side; which messages cross between the host's modem and Android, and when;
// and the SIM's files as Android reads them. The protocol folder is the only argument.

#include <fstream>
#include <sstream>
#include <string>
#include <utility>
#include <vector>

#include "cellular_messages.h"
#include "envelope.pb.h"
#include "radio_session.h"
#include "sim_files.h"
#include "test_main.h"

using namespace dsa::radio;
namespace v1 = ::dsx::control::v1;

namespace {

std::string gProtocolDir;

using Bytes = std::vector<uint8_t>;

Bytes vector(const std::string& name) {
    std::ifstream in(gProtocolDir + "/../../../dsx/protocol/vectors/control.vectors");
    std::string line;
    while (std::getline(in, line)) {
        std::istringstream fields(line);
        std::string key, hex;
        fields >> key >> hex;
        if (key == name) {
            Bytes bytes;
            EXPECT_TRUE(bytesFromHex(hex, &bytes));
            return bytes;
        }
    }
    ::dsa::test::fail(__FILE__, __LINE__, "the vectors have no case " + name);
    return {};
}

HostMessage decode(const Bytes& bytes) { return decodeHostMessage(bytes.data(), bytes.size()); }

// A message for the user, and the report on one the user sent.
const Bytes kDeliver = {0x00, 0x04, 0x05};
const Bytes kReport = {0x02, 0x91, 0x51, 0x02, 0x07};

HostMessage state(Sim sim = Sim::Ready) {
    HostMessage said;
    said.kind = HostMessage::Kind::State;
    said.modem.sim = sim;
    said.modem.registration = Registration::Home;
    return said;
}

HostMessage received(uint32_t id, const Bytes& pdu) {
    HostMessage said;
    said.kind = HostMessage::Kind::Received;
    said.id = id;
    said.pdu = pdu;
    return said;
}

HostMessage sent(uint32_t id, Outcome outcome) {
    HostMessage said;
    said.kind = HostMessage::Kind::Sent;
    said.id = id;
    said.outcome = outcome;
    said.reference = 42;
    return said;
}

HostMessage gone() {
    HostMessage said;
    said.kind = HostMessage::Kind::Gone;
    return said;
}

// A session with a host that spoke and an Android that listens.
Session running() {
    Session session(7);
    session.connected();
    session.androidListens();
    session.fromHost(state());
    return session;
}

}  // namespace

TEST(fr62_the_messages_are_those_of_the_protocol) {
    EXPECT_EQ(encodeListening(true), vector("cellular_listening"));
    EXPECT_EQ(encodeRoom(), vector("cellular_room"));

    v1::Envelope wanted;
    const Bytes acknowledge = vector("cellular_acknowledge");
    EXPECT_TRUE(wanted.ParseFromArray(acknowledge.data(), static_cast<int>(acknowledge.size())));
    EXPECT_EQ(encodeAcknowledge(wanted.cellular_acknowledge().id(), true), acknowledge);
    const Bytes noRoom = vector("cellular_acknowledge_no_room");
    EXPECT_TRUE(wanted.ParseFromArray(noRoom.data(), static_cast<int>(noRoom.size())));
    EXPECT_EQ(encodeAcknowledge(wanted.cellular_acknowledge().id(), false), noRoom);
    const Bytes send = vector("cellular_send");
    EXPECT_TRUE(wanted.ParseFromArray(send.data(), static_cast<int>(send.size())));
    const std::string& pdu = wanted.cellular_send().pdu();
    EXPECT_EQ(encodeSend(wanted.cellular_send().id(), Bytes(pdu.begin(), pdu.end())), send);

    const HostMessage home = decode(vector("host_cellular_home"));
    EXPECT_TRUE(home.kind == HostMessage::Kind::State);
    EXPECT_TRUE(home.modem.sim == Sim::Ready);
    EXPECT_TRUE(home.modem.registration == Registration::Home);
    EXPECT_TRUE(home.modem.technology == Technology::Lte);
    EXPECT_TRUE(!home.modem.network.empty() && !home.modem.networkName.empty());
    EXPECT_TRUE(home.modem.signal.has_value());
    EXPECT_TRUE(!home.modem.simId.empty() && !home.modem.subscriber.empty());
    EXPECT_TRUE(!home.modem.number.empty() && !home.modem.deviceId.empty());
    EXPECT_TRUE(decode(vector("host_cellular_absent")).modem.sim == Sim::Absent);

    const HostMessage arrived = decode(vector("cellular_received"));
    EXPECT_TRUE(arrived.kind == HostMessage::Kind::Received);
    EXPECT_TRUE(!arrived.pdu.empty());
    const HostMessage ok = decode(vector("cellular_sent"));
    EXPECT_TRUE(ok.kind == HostMessage::Kind::Sent && ok.outcome == Outcome::Sent);
    EXPECT_EQ(ok.reference, 42);
    const HostMessage failed = decode(vector("cellular_sent_failed"));
    EXPECT_TRUE(failed.outcome == Outcome::Failed);
    EXPECT_EQ(failed.cause.value_or(-1), 38);

    // dsa-channeld's word that the host is gone, and what is not about the modem.
    v1::Envelope empty;
    empty.mutable_host_cellular();
    const std::string bytes = empty.SerializeAsString();
    EXPECT_TRUE(decode(Bytes(bytes.begin(), bytes.end())).kind == HostMessage::Kind::Gone);
    EXPECT_TRUE(decode({}).kind == HostMessage::Kind::None);
}

TEST(fr62_a_message_reaches_android_once_and_is_answered_for) {
    Session session = running();
    const Actions arrived = session.fromHost(received(3, kDeliver));
    EXPECT_TRUE(arrived.toAndroid.has_value());
    EXPECT_EQ(arrived.toAndroid->pdu, kDeliver);
    EXPECT_TRUE(!arrived.toAndroid->statusReport);
    EXPECT_TRUE(!arrived.toHost.has_value());

    EXPECT_EQ(*session.acknowledge(true, false).toHost, encodeAcknowledge(3, true));
    const Actions again = session.acknowledge(true, false);
    EXPECT_TRUE(!again.done && !again.toHost.has_value());

    EXPECT_TRUE(session.fromHost(received(4, kReport)).toAndroid->statusReport);
}

TEST(fr62_what_was_for_the_hal_before_is_passed_over) {
    Session session(7);
    session.androidListens();
    EXPECT_EQ(*session.connected().toHost, encodeListening(true));
    EXPECT_TRUE(!session.fromHost(received(1, kDeliver)).toAndroid.has_value());
    EXPECT_TRUE(session.fromHost(sent(7, Outcome::Sent)).ended.empty());
    EXPECT_TRUE(session.fromHost(state()).modemSaid);
    EXPECT_TRUE(session.fromHost(received(2, kDeliver)).toAndroid.has_value());
}

TEST(fr62_a_message_waits_for_androids_telephony_and_its_radio) {
    Session session(7);
    session.connected();
    session.fromHost(state());
    EXPECT_TRUE(!session.fromHost(received(1, kDeliver)).toAndroid.has_value());
    // Not handed over yet, so nothing answers for it.
    EXPECT_TRUE(!session.acknowledge(true, false).done);
    EXPECT_TRUE(session.androidListens().toAndroid.has_value());
    // The phone process started again before it answered.
    EXPECT_TRUE(session.androidListens().toAndroid.has_value());
    session.acknowledge(true, false);
    EXPECT_TRUE(!session.androidListens().toAndroid.has_value());

    // Airplane mode in Android.
    session.power(false);
    EXPECT_TRUE(!session.inService());
    EXPECT_TRUE(!session.fromHost(received(2, kDeliver)).toAndroid.has_value());
    EXPECT_TRUE(session.power(true).toAndroid.has_value());
    EXPECT_TRUE(session.inService());
}

TEST(fr62_without_room_the_host_is_told_so_and_then_that_there_is) {
    Session session = running();
    // Android says so when the storage is low no more; nobody waits for it yet.
    EXPECT_TRUE(!session.room().toHost.has_value());
    session.fromHost(received(1, kDeliver));
    EXPECT_EQ(*session.acknowledge(false, true).toHost, encodeAcknowledge(1, false));
    EXPECT_EQ(*session.room().toHost, encodeRoom());
    EXPECT_TRUE(!session.room().toHost.has_value());

    // One Android can never use does not keep the ones after it.
    session.fromHost(received(2, kDeliver));
    EXPECT_EQ(*session.acknowledge(false, false).toHost, encodeAcknowledge(2, true));
}

TEST(fr62_a_message_android_sends_goes_out_once_and_ends_once) {
    Session session = running();
    const Actions sending = session.send(100, false, "", "0100");
    EXPECT_EQ(*sending.toHost, encodeSend(7, {0x00, 0x01, 0x00}));
    EXPECT_TRUE(sending.ended.empty());
    EXPECT_EQ(*session.send(101, true, "0291F1", "0100").toHost, encodeSend(8, {0x02, 0x91, 0xF1, 0x01, 0x00}));

    const Actions second = session.fromHost(sent(8, Outcome::Refused));
    EXPECT_EQ(second.ended.size(), 1u);
    EXPECT_EQ(second.ended[0].serial, 101);
    EXPECT_TRUE(second.ended[0].expectMore && second.ended[0].outcome == Outcome::Refused);
    const Actions first = session.fromHost(sent(7, Outcome::Sent));
    EXPECT_EQ(first.ended.size(), 1u);
    EXPECT_EQ(first.ended[0].serial, 100);
    EXPECT_EQ(first.ended[0].reference, 42);
    EXPECT_TRUE(session.fromHost(sent(7, Outcome::Sent)).ended.empty());
}

TEST(fr62_what_cannot_be_sent_ends_at_once) {
    Session session = running();
    for (const auto& [centre, message] : std::vector<std::pair<std::string, std::string>>{
             {"", ""}, {"", "010"}, {"", "01zz"}, {"03911", "0100"}, {"0391F1", "0100"}, {"xx", "0100"}}) {
        const Actions actions = session.send(1, false, centre, message);
        EXPECT_TRUE(!actions.toHost.has_value());
        EXPECT_EQ(actions.ended.size(), 1u);
        EXPECT_TRUE(actions.ended[0].outcome == Outcome::Malformed);
    }
    session.fromHost(state(Sim::Locked));
    EXPECT_TRUE(session.send(2, false, "", "0100").ended[0].outcome == Outcome::NoService);
    session.fromHost(state());
    session.power(false);
    EXPECT_TRUE(session.send(3, false, "", "0100").ended[0].outcome == Outcome::NoService);
}

TEST(fr62_a_host_or_daemon_that_goes_leaves_nothing_waiting) {
    Session session = running();
    session.send(1, false, "", "0100");
    session.fromHost(received(1, kDeliver));
    const Actions left = session.fromHost(gone());
    EXPECT_EQ(left.ended.size(), 1u);
    EXPECT_TRUE(left.ended[0].outcome == Outcome::Failed);
    // The next host hands the message over under a number of its own.
    EXPECT_TRUE(!session.acknowledge(true, false).done);
    // Android goes on seeing the modem as it was.
    EXPECT_TRUE(session.modem().has_value());
    EXPECT_TRUE(session.send(2, false, "", "0100").ended[0].outcome == Outcome::NoService);

    session.fromHost(state());
    session.send(3, false, "", "0100");
    EXPECT_EQ(session.connected().ended.size(), 1u);
    session.fromHost(state());
    session.send(4, false, "", "0100");
    EXPECT_EQ(session.hostUnreachable().ended.size(), 1u);
}

TEST(fr62_the_sims_files_say_what_the_host_knows) {
    Modem modem;
    modem.sim = Sim::Ready;
    modem.registration = Registration::Home;
    modem.network = "001010";
    modem.subscriber = "001010000000001";
    modem.simId = "8900100000000000001";
    modem.number = "+15550100";
    const SimFiles files(modem);

    const SimAnswer about = files.command(0xC0, SimFiles::kIccid, 0, 0, 15);
    EXPECT_EQ(about.sw1, 0x90);
    EXPECT_EQ(about.data, std::string("0000000A2FE2040000000000020000"));
    EXPECT_EQ(files.command(0xB0, SimFiles::kIccid, 0, 0, 10).data, std::string("980001000000000000F1"));

    const SimAnswer record = files.command(0xC0, SimFiles::kMsisdn, 0, 0, 15);
    EXPECT_EQ(record.data, std::string("0000000E6F4004000000000002010E"));
    EXPECT_EQ(files.command(0xB2, SimFiles::kMsisdn, 1, 4, 14).data, std::string("059151551000FFFFFFFFFFFFFFFF"));
    EXPECT_EQ(files.command(0xB2, SimFiles::kMsisdn, 2, 4, 14).sw1, 0x6A);

    // Three digits of the network's code, from where the identity begins as the network does.
    EXPECT_EQ(files.command(0xB0, SimFiles::kAd, 0, 0, 4).data, std::string("00000003"));
    EXPECT_EQ(files.command(0xB0, SimFiles::kAd, 0, 0, 5).sw1, 0x6C);
    EXPECT_EQ(files.command(0xB0, SimFiles::kAd, 0, 9, 1).sw1, 0x6B);

    // Every other file is not there, and nothing can be written.
    EXPECT_EQ(files.command(0xB0, 0x6F46, 0, 0, 17).sw2, 0x82);
    EXPECT_EQ(files.command(0xD6, SimFiles::kIccid, 0, 0, 10).sw2, 0x81);
}

TEST(fr62_what_the_host_does_not_know_is_no_file) {
    Modem modem;
    modem.sim = Sim::Ready;
    modem.registration = Registration::Roaming;
    modem.network = "00101";
    modem.subscriber = "001010000000001";
    modem.number = "*100#";
    const SimFiles files(modem);
    for (const int32_t file : {SimFiles::kIccid, SimFiles::kMsisdn, SimFiles::kAd}) {
        EXPECT_EQ(files.command(0xC0, file, 0, 0, 15).sw1, 0x6A);
    }
    // Nor is anything of a SIM that waits for its PIN.
    modem.simId = "8900100000000000001";
    modem.sim = Sim::Locked;
    EXPECT_TRUE(SimFiles(modem) == SimFiles());
}

int main(int argc, char** argv) {
    if (argc != 2) {
        std::fprintf(stderr, "usage: %s <protocol folder>\n", argv[0]);
        return 2;
    }
    gProtocolDir = argv[1];
    return ::dsa::test::runAll();
}
