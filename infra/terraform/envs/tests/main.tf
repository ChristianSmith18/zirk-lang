locals {
  labels = { purpose = "zirk-platform-tests" }
  guest  = "${path.module}/../../../guest"

  systems = {
    linux     = { image = "ubuntu-os-cloud/ubuntu-2404-lts-amd64", machine = "c3d-standard-8", disk = "pd-balanced", account = "linux" }
    linux-arm = { image = "ubuntu-os-cloud/ubuntu-2404-lts-arm64", machine = "c4a-standard-8", disk = "hyperdisk-balanced", account = "linux" }
    windows   = { image = "windows-cloud/windows-2025", machine = "c3d-standard-8", disk = "pd-balanced", account = "windows" }
  }

  startup = {
    linux     = { startup-script = file("${local.guest}/linux.sh") }
    linux-arm = { startup-script = file("${local.guest}/linux.sh") }
    windows   = { windows-startup-script-ps1 = file("${local.guest}/windows.ps1") }
  }
}

module "project_services" {
  source     = "../../modules/project-services"
  project_id = var.project_id
}

module "network" {
  source     = "../../modules/network"
  name       = "zirk-platform-tests"
  region     = var.region
  depends_on = [module.project_services]
}

# Linux and Windows have an account each, so one cannot change the results or the life of the
# other. Both Linux machines share theirs.
resource "google_service_account" "machine" {
  for_each = toset([for system in local.systems : system.account])

  account_id   = "zirk-test-${each.key}"
  display_name = "Zirk temporary test machine, ${each.key}"
  depends_on   = [module.project_services]
}

module "results_bucket" {
  source          = "../../modules/results-bucket"
  project_id      = var.project_id
  name            = "${var.project_id}-zirk-platform-tests"
  location        = var.region
  labels          = local.labels
  machine_members = { for name, system in local.systems : name => google_service_account.machine[system.account].member }
}

module "vm" {
  source   = "../../modules/test-vm"
  for_each = var.systems

  name                  = "xotl-test-${each.key}-${var.run_id}"
  zone                  = var.zone
  machine_type          = local.systems[each.key].machine
  disk_type             = local.systems[each.key].disk
  disk_size_gb          = var.disk_size_gb
  image                 = local.systems[each.key].image
  subnetwork            = module.network.subnetwork
  service_account_email = google_service_account.machine[local.systems[each.key].account].email
  labels                = merge(local.labels, { system = each.key, run = var.run_id })
  max_minutes           = var.max_minutes

  metadata = merge(local.startup[each.key], {
    zirk-system  = each.key
    zirk-bucket  = module.results_bucket.name
    zirk-run     = var.run_id
    zirk-minutes = tostring(var.max_minutes)
    zirk-filter  = var.test_filter
    zirk-kit     = var.kit_program
    zirk-only    = var.kit_only ? "kit" : ""
    zirk-suite   = file("${local.guest}/suite.sh")
    zirk-nextest = file("${local.guest}/nextest.toml")
  })
}
