// Copyright 2026 The DSA Authors
// SPDX-License-Identifier: Apache-2.0
//
// IRadioNetwork (android.hardware.radio.network, version 4): the network the host's modem is on.
// Messages need the network's circuit side, which Android calls voice, so that is what the modem's
// registration is told as. The guest's data never goes through here, so the data side is on no
// network and looks for none, and Android sets up no connection on it. Which network and which
// technology the modem uses is the host's to choose.

#include <aidl/android/hardware/radio/RadioConst.h>
#include <aidl/android/hardware/radio/network/BnRadioNetwork.h>

#include <atomic>
#include <limits>

#include "radio.h"

namespace dsa::radio {

namespace network = hal::network;

network::SignalStrength signalOf(const View& view) {
    constexpr int32_t kUnknown = hal::RadioConst::VALUE_UNAVAILABLE;
    network::SignalStrength strength;
    strength.gsm.signalStrength = strength.gsm.bitErrorRate = strength.gsm.timingAdvance = kUnknown;
    strength.cdma.dbm = strength.cdma.ecio = kUnknown;
    strength.evdo.dbm = strength.evdo.ecio = strength.evdo.signalNoiseRatio = kUnknown;
    strength.lte.signalStrength = strength.lte.rsrp = strength.lte.rsrq = strength.lte.rssnr = kUnknown;
    strength.lte.cqi = strength.lte.timingAdvance = strength.lte.cqiTableIndex = kUnknown;
    strength.tdscdma.signalStrength = strength.tdscdma.bitErrorRate = strength.tdscdma.rscp = kUnknown;
    strength.wcdma.signalStrength = strength.wcdma.bitErrorRate = kUnknown;
    strength.wcdma.rscp = strength.wcdma.ecno = kUnknown;
    strength.nr.ssRsrp = strength.nr.ssRsrq = strength.nr.ssSinr = kUnknown;
    strength.nr.csiRsrp = strength.nr.csiRsrq = strength.nr.csiSinr = kUnknown;
    strength.nr.csiCqiTableIndex = kUnknown;
    strength.nr.timingAdvance = kUnknown;
    if (!view.available() || !view.powered || !view.modem->signal) {
        return strength;
    }
    const int32_t signal = *view.modem->signal;
    switch (view.modem->technology) {
        case Technology::Unknown:
        case Technology::Gsm:
            strength.gsm.signalStrength = signal;
            break;
        case Technology::Umts:
            strength.wcdma.signalStrength = signal;
            break;
        case Technology::Lte:
        // 5G has no measure on the scale the host gives, so Android gets it on LTE's.
        case Technology::Nr:
            strength.lte.signalStrength = signal;
            break;
    }
    return strength;
}

namespace {

hal::RadioTechnology technologyOf(const View& view) {
    if (!view.inService) {
        return hal::RadioTechnology::UNKNOWN;
    }
    switch (view.modem->technology) {
        case Technology::Gsm:
            return hal::RadioTechnology::GSM;
        case Technology::Umts:
            return hal::RadioTechnology::UMTS;
        case Technology::Lte:
            return hal::RadioTechnology::LTE;
        case Technology::Nr:
            return hal::RadioTechnology::NR;
        case Technology::Unknown:
            break;
    }
    return hal::RadioTechnology::UNKNOWN;
}

network::RegState registrationOf(const View& view) {
    if (!view.available() || !view.powered) {
        return network::RegState::NOT_REG_MT_NOT_SEARCHING_OP;
    }
    switch (view.modem->registration) {
        case Registration::Home:
            return view.inService ? network::RegState::REG_HOME : network::RegState::NOT_REG_MT_NOT_SEARCHING_OP;
        case Registration::Roaming:
            return view.inService ? network::RegState::REG_ROAMING : network::RegState::NOT_REG_MT_NOT_SEARCHING_OP;
        case Registration::Searching:
            return network::RegState::NOT_REG_MT_SEARCHING_OP;
        case Registration::Denied:
            return network::RegState::REG_DENIED;
        case Registration::None:
            break;
    }
    return network::RegState::NOT_REG_MT_NOT_SEARCHING_OP;
}

class Network : public network::BnRadioNetwork {
   public:
    explicit Network(Radio& radio) : mRadio(radio) {}

    ndk::ScopedAStatus setResponseFunctions(
        const std::shared_ptr<network::IRadioNetworkResponse>& response,
        const std::shared_ptr<network::IRadioNetworkIndication>& indication) override {
        mRadio.networkResponse.set(response);
        mRadio.networkIndication.set(indication);
        mRadio.networkListens();
        return done();
    }
    ndk::ScopedAStatus responseAcknowledgement() override { return done(); }

    ndk::ScopedAStatus getVoiceRegistrationState(int32_t serial) override {
        const View view = mRadio.view();
        network::RegStateResult state;
        state.regState = registrationOf(view);
        state.rat = technologyOf(view);
        if (view.inService) {
            state.registeredPlmn = view.modem->network;
        }
        mRadio.networkResponse->getVoiceRegistrationStateResponse(answer(serial), state);
        return done();
    }
    ndk::ScopedAStatus getDataRegistrationState(int32_t serial) override {
        network::RegStateResult state;
        state.regState = network::RegState::NOT_REG_MT_NOT_SEARCHING_OP;
        mRadio.networkResponse->getDataRegistrationStateResponse(answer(serial), state);
        return done();
    }
    ndk::ScopedAStatus getOperator(int32_t serial) override {
        const View view = mRadio.view();
        const std::string name = view.inService ? view.modem->networkName : "";
        mRadio.networkResponse->getOperatorResponse(answer(serial), name, name,
                                                    view.inService ? view.modem->network : "");
        return done();
    }
    ndk::ScopedAStatus getVoiceRadioTechnology(int32_t serial) override {
        mRadio.networkResponse->getVoiceRadioTechnologyResponse(answer(serial), technologyOf(mRadio.view()));
        return done();
    }
    ndk::ScopedAStatus getSignalStrength(int32_t serial) override {
        mRadio.networkResponse->getSignalStrengthResponse(answer(serial), signalOf(mRadio.view()));
        return done();
    }
    ndk::ScopedAStatus getCellInfoList(int32_t serial) override {
        // The host does not say which cells there are, which would tell where the user is.
        mRadio.networkResponse->getCellInfoListResponse(answer(serial), {});
        return done();
    }
    ndk::ScopedAStatus getNetworkSelectionMode(int32_t serial) override {
        mRadio.networkResponse->getNetworkSelectionModeResponse(answer(serial), /*manual*/ false);
        return done();
    }
    ndk::ScopedAStatus setNetworkSelectionModeAutomatic(int32_t serial) override {
        mRadio.networkResponse->setNetworkSelectionModeAutomaticResponse(answer(serial));
        return done();
    }

    // Kept for Android, which asks again what it set. The modem keeps the host's choice.
    ndk::ScopedAStatus getAllowedNetworkTypesBitmap(int32_t serial) override {
        mRadio.networkResponse->getAllowedNetworkTypesBitmapResponse(answer(serial), mAllowedTypes);
        return done();
    }
    ndk::ScopedAStatus setAllowedNetworkTypesBitmap(int32_t serial, int32_t types) override {
        mAllowedTypes = types;
        mRadio.networkResponse->setAllowedNetworkTypesBitmapResponse(answer(serial));
        return done();
    }
    ndk::ScopedAStatus getUsageSetting(int32_t serial) override {
        mRadio.networkResponse->getUsageSettingResponse(answer(serial), network::UsageSetting::DATA_CENTRIC);
        return done();
    }
    ndk::ScopedAStatus setUsageSetting(int32_t serial, network::UsageSetting setting) override {
        mRadio.networkResponse->setUsageSettingResponse(
            answer(serial, setting == network::UsageSetting::DATA_CENTRIC ? hal::RadioError::NONE
                                                                          : hal::RadioError::INVALID_ARGUMENTS));
        return done();
    }

    // Android is told of every change the host reports, whatever it asks to be told of.
    ndk::ScopedAStatus setCellInfoListRate(int32_t serial, int32_t) override {
        mRadio.networkResponse->setCellInfoListRateResponse(answer(serial));
        return done();
    }
    ndk::ScopedAStatus setIndicationFilter(int32_t serial, int32_t) override {
        mRadio.networkResponse->setIndicationFilterResponse(answer(serial));
        return done();
    }
    ndk::ScopedAStatus setSignalStrengthReportingCriteria(int32_t serial,
                                                          const std::vector<network::SignalThresholdInfo>&) override {
        mRadio.networkResponse->setSignalStrengthReportingCriteriaResponse(answer(serial));
        return done();
    }

    // What the host does not lend.
    ndk::ScopedAStatus getAvailableNetworks(int32_t serial) override {
        mRadio.networkResponse->getAvailableNetworksResponse(notSupported(serial), {});
        return done();
    }
    ndk::ScopedAStatus getBarringInfo(int32_t serial) override {
        mRadio.networkResponse->getBarringInfoResponse(notSupported(serial), {}, {});
        return done();
    }
    ndk::ScopedAStatus getSystemSelectionChannels(int32_t serial) override {
        mRadio.networkResponse->getSystemSelectionChannelsResponse(notSupported(serial), {});
        return done();
    }
    ndk::ScopedAStatus setSystemSelectionChannels(int32_t serial, bool,
                                                  const std::vector<network::RadioAccessSpecifier>&) override {
        mRadio.networkResponse->setSystemSelectionChannelsResponse(notSupported(serial));
        return done();
    }
    ndk::ScopedAStatus isNrDualConnectivityEnabled(int32_t serial) override {
        mRadio.networkResponse->isNrDualConnectivityEnabledResponse(notSupported(serial), false);
        return done();
    }
    ndk::ScopedAStatus setNrDualConnectivityState(int32_t serial, network::NrDualConnectivityState) override {
        mRadio.networkResponse->setNrDualConnectivityStateResponse(notSupported(serial));
        return done();
    }
    ndk::ScopedAStatus setBarringPassword(int32_t serial, const std::string&, const std::string&,
                                          const std::string&) override {
        mRadio.networkResponse->setBarringPasswordResponse(notSupported(serial));
        return done();
    }
    ndk::ScopedAStatus setLinkCapacityReportingCriteria(int32_t serial, int32_t, int32_t, int32_t,
                                                        const std::vector<int32_t>&, const std::vector<int32_t>&,
                                                        hal::AccessNetwork) override {
        mRadio.networkResponse->setLinkCapacityReportingCriteriaResponse(notSupported(serial));
        return done();
    }
    ndk::ScopedAStatus setNetworkSelectionModeManual(int32_t serial, const std::string&,
                                                     hal::AccessNetwork) override {
        mRadio.networkResponse->setNetworkSelectionModeManualResponse(notSupported(serial));
        return done();
    }
    ndk::ScopedAStatus startNetworkScan(int32_t serial, const network::NetworkScanRequest&) override {
        mRadio.networkResponse->startNetworkScanResponse(notSupported(serial));
        return done();
    }
    ndk::ScopedAStatus stopNetworkScan(int32_t serial) override {
        mRadio.networkResponse->stopNetworkScanResponse(notSupported(serial));
        return done();
    }
    ndk::ScopedAStatus supplyNetworkDepersonalization(int32_t serial, const std::string&) override {
        mRadio.networkResponse->supplyNetworkDepersonalizationResponse(notSupported(serial), -1);
        return done();
    }
    ndk::ScopedAStatus setEmergencyMode(int32_t serial, network::EmergencyMode) override {
        mRadio.networkResponse->setEmergencyModeResponse(notSupported(serial), {});
        return done();
    }
    ndk::ScopedAStatus triggerEmergencyNetworkScan(int32_t serial,
                                                   const network::EmergencyNetworkScanTrigger&) override {
        mRadio.networkResponse->triggerEmergencyNetworkScanResponse(notSupported(serial));
        return done();
    }
    ndk::ScopedAStatus cancelEmergencyNetworkScan(int32_t serial, bool) override {
        mRadio.networkResponse->cancelEmergencyNetworkScanResponse(notSupported(serial));
        return done();
    }
    ndk::ScopedAStatus exitEmergencyMode(int32_t serial) override {
        mRadio.networkResponse->exitEmergencyModeResponse(notSupported(serial));
        return done();
    }
    ndk::ScopedAStatus setNullCipherAndIntegrityEnabled(int32_t serial, bool) override {
        mRadio.networkResponse->setNullCipherAndIntegrityEnabledResponse(notSupported(serial));
        return done();
    }
    ndk::ScopedAStatus isNullCipherAndIntegrityEnabled(int32_t serial) override {
        mRadio.networkResponse->isNullCipherAndIntegrityEnabledResponse(notSupported(serial), false);
        return done();
    }
    ndk::ScopedAStatus isN1ModeEnabled(int32_t serial) override {
        mRadio.networkResponse->isN1ModeEnabledResponse(notSupported(serial), false);
        return done();
    }
    ndk::ScopedAStatus setN1ModeEnabled(int32_t serial, bool) override {
        mRadio.networkResponse->setN1ModeEnabledResponse(notSupported(serial));
        return done();
    }
    ndk::ScopedAStatus isCellularIdentifierTransparencyEnabled(int32_t serial) override {
        mRadio.networkResponse->isCellularIdentifierTransparencyEnabledResponse(notSupported(serial), false);
        return done();
    }
    ndk::ScopedAStatus setCellularIdentifierTransparencyEnabled(int32_t serial, bool) override {
        mRadio.networkResponse->setCellularIdentifierTransparencyEnabledResponse(notSupported(serial));
        return done();
    }
    ndk::ScopedAStatus setSecurityAlgorithmsUpdatedEnabled(int32_t serial, bool) override {
        mRadio.networkResponse->setSecurityAlgorithmsUpdatedEnabledResponse(notSupported(serial));
        return done();
    }
    ndk::ScopedAStatus isSecurityAlgorithmsUpdatedEnabled(int32_t serial) override {
        mRadio.networkResponse->isSecurityAlgorithmsUpdatedEnabledResponse(notSupported(serial), false);
        return done();
    }
    ndk::ScopedAStatus setSatellitePlmn(int32_t serial, const std::vector<std::string>&,
                                        const std::vector<std::string>&) override {
        mRadio.networkResponse->setSatellitePlmnResponse(notSupported(serial));
        return done();
    }
    ndk::ScopedAStatus setSatelliteEnabledForCarrier(int32_t serial, bool) override {
        mRadio.networkResponse->setSatelliteEnabledForCarrierResponse(notSupported(serial));
        return done();
    }
    ndk::ScopedAStatus isSatelliteEnabledForCarrier(int32_t serial) override {
        mRadio.networkResponse->isSatelliteEnabledForCarrierResponse(notSupported(serial), false);
        return done();
    }

    ndk::ScopedAStatus getAvailableBandModes(int32_t) override { return retired(); }
    ndk::ScopedAStatus getCdmaRoamingPreference(int32_t) override { return retired(); }
    ndk::ScopedAStatus getImsRegistrationState(int32_t) override { return retired(); }
    ndk::ScopedAStatus setBandMode(int32_t, network::RadioBandMode) override { return retired(); }
    ndk::ScopedAStatus setCdmaRoamingPreference(int32_t, network::CdmaRoamingType) override { return retired(); }
    ndk::ScopedAStatus setLocationUpdates(int32_t, bool) override { return retired(); }
    ndk::ScopedAStatus setSuppServiceNotifications(int32_t, bool) override { return retired(); }

   private:
    Radio& mRadio;
    std::atomic<int32_t> mAllowedTypes{std::numeric_limits<int32_t>::max()};
};

}  // namespace

std::shared_ptr<ndk::ICInterface> makeNetwork(Radio& radio) { return ndk::SharedRefBase::make<Network>(radio); }

}  // namespace dsa::radio
