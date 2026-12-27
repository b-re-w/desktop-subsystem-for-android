// Copyright 2026 The DSA Authors
// SPDX-License-Identifier: Apache-2.0
//
// IRadioMessaging (android.hardware.radio.messaging, version 4): text messages through the host's
// modem. Which app may send one is decided before a call gets here, by Android's own permission
// and its limits. Emergency alerts are not taken from the modem, so nothing of them is set up.

#include <aidl/android/hardware/radio/messaging/BnRadioMessaging.h>

#include "radio.h"

namespace dsa::radio {

namespace {

namespace messaging = hal::messaging;

class Messaging : public messaging::BnRadioMessaging {
   public:
    explicit Messaging(Radio& radio) : mRadio(radio) {}

    ndk::ScopedAStatus setResponseFunctions(
        const std::shared_ptr<messaging::IRadioMessagingResponse>& response,
        const std::shared_ptr<messaging::IRadioMessagingIndication>& indication) override {
        mRadio.messagingResponse.set(response);
        mRadio.messagingIndication.set(indication);
        mRadio.perform([](Session& session) { return session.androidListens(); });
        return done();
    }

    ndk::ScopedAStatus sendSms(int32_t serial, const messaging::GsmSmsMessage& message) override {
        return send(serial, false, message);
    }
    ndk::ScopedAStatus sendSmsExpectMore(int32_t serial, const messaging::GsmSmsMessage& message) override {
        return send(serial, true, message);
    }

    ndk::ScopedAStatus acknowledgeLastIncomingGsmSms(int32_t serial, bool success,
                                                     messaging::SmsAcknowledgeFailCause cause) override {
        const bool noRoom = cause == messaging::SmsAcknowledgeFailCause::MEMORY_CAPACITY_EXCEEDED;
        const bool there =
            mRadio.perform([&](Session& session) { return session.acknowledge(success, noRoom); });
        mRadio.messagingResponse->acknowledgeLastIncomingGsmSmsResponse(
            answer(serial, there ? hal::RadioError::NONE : hal::RadioError::NO_SMS_TO_ACK));
        return done();
    }
    ndk::ScopedAStatus reportSmsMemoryStatus(int32_t serial, bool available) override {
        if (available) {
            mRadio.perform([](Session& session) { return session.room(); });
        }
        mRadio.messagingResponse->reportSmsMemoryStatusResponse(answer(serial));
        return done();
    }
    ndk::ScopedAStatus responseAcknowledgement() override { return done(); }

    // The host's modem answers the network itself, and its messages stay the host's to delete.
    ndk::ScopedAStatus acknowledgeIncomingGsmSmsWithPdu(int32_t serial, bool, const std::string&) override {
        mRadio.messagingResponse->acknowledgeIncomingGsmSmsWithPduResponse(notSupported(serial));
        return done();
    }
    ndk::ScopedAStatus deleteSmsOnSim(int32_t serial, int32_t) override {
        mRadio.messagingResponse->deleteSmsOnSimResponse(notSupported(serial));
        return done();
    }
    ndk::ScopedAStatus writeSmsToSim(int32_t serial, const messaging::SmsWriteArgs&) override {
        mRadio.messagingResponse->writeSmsToSimResponse(notSupported(serial), -1);
        return done();
    }
    ndk::ScopedAStatus getSmscAddress(int32_t serial) override {
        mRadio.messagingResponse->getSmscAddressResponse(notSupported(serial), "");
        return done();
    }
    ndk::ScopedAStatus setSmscAddress(int32_t serial, const std::string&) override {
        mRadio.messagingResponse->setSmscAddressResponse(notSupported(serial));
        return done();
    }
    ndk::ScopedAStatus sendImsSms(int32_t serial, const messaging::ImsSmsMessage&) override {
        mRadio.messagingResponse->sendImsSmsResponse(notSupported(serial), {});
        return done();
    }
    ndk::ScopedAStatus getGsmBroadcastConfig(int32_t serial) override {
        mRadio.messagingResponse->getGsmBroadcastConfigResponse(notSupported(serial), {});
        return done();
    }
    ndk::ScopedAStatus setGsmBroadcastActivation(int32_t serial, bool) override {
        mRadio.messagingResponse->setGsmBroadcastActivationResponse(notSupported(serial));
        return done();
    }
    ndk::ScopedAStatus setGsmBroadcastConfig(int32_t serial,
                                             const std::vector<messaging::GsmBroadcastSmsConfigInfo>&) override {
        mRadio.messagingResponse->setGsmBroadcastConfigResponse(notSupported(serial));
        return done();
    }

    ndk::ScopedAStatus acknowledgeLastIncomingCdmaSms(int32_t, const messaging::CdmaSmsAck&) override {
        return retired();
    }
    ndk::ScopedAStatus deleteSmsOnRuim(int32_t, int32_t) override { return retired(); }
    ndk::ScopedAStatus getCdmaBroadcastConfig(int32_t) override { return retired(); }
    ndk::ScopedAStatus sendCdmaSms(int32_t, const messaging::CdmaSmsMessage&) override { return retired(); }
    ndk::ScopedAStatus sendCdmaSmsExpectMore(int32_t, const messaging::CdmaSmsMessage&) override {
        return retired();
    }
    ndk::ScopedAStatus setCdmaBroadcastActivation(int32_t, bool) override { return retired(); }
    ndk::ScopedAStatus setCdmaBroadcastConfig(int32_t,
                                              const std::vector<messaging::CdmaBroadcastSmsConfigInfo>&) override {
        return retired();
    }
    ndk::ScopedAStatus writeSmsToRuim(int32_t, const messaging::CdmaSmsWriteArgs&) override { return retired(); }

   private:
    ndk::ScopedAStatus send(int32_t serial, bool expectMore, const messaging::GsmSmsMessage& message) {
        mRadio.perform([&](Session& session) {
            return session.send(serial, expectMore, message.smscPdu, message.pdu);
        });
        return done();
    }

    Radio& mRadio;
};

}  // namespace

std::shared_ptr<ndk::ICInterface> makeMessaging(Radio& radio) { return ndk::SharedRefBase::make<Messaging>(radio); }

}  // namespace dsa::radio
