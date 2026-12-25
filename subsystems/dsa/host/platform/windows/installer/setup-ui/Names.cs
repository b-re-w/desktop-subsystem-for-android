namespace Dsx.Setup
{
    /// <summary>What DSA's setup is called where no user reads it: every name here is one that
    /// something else knows it by.</summary>
    internal static class Names
    {
        /// <summary>The setup program, in its log lines and to UI Automation.</summary>
        internal const string Setup = "DsaSetup";

        /// <summary>The package's id in bundle.wxs.</summary>
        internal const string PackageId = "DsaPackage";

        /// <summary>The bundle variable and the package property that say which causes of
        /// virtualization being off to turn on.</summary>
        internal const string VirtualizationVariable = "DSA_ENABLE_VIRTUALIZATION";
    }
}
