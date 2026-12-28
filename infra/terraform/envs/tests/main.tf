locals {
  labels = { purpose = "zirk-platform-tests" }
  guest  = "${path.module}/../../../guest"

  images = {
    linux   = "ubuntu-os-cloud/ubuntu-2404-lts-amd64"
    windows = "windows-cloud/windows-2025"
  }

  startup = {
    linux   = { startup-script = file("${local.guest}/linux.sh") }
    windows = { windows-startup-script-ps1 = file("${local.guest}/windows.ps1") }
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

# One account for each system, so one machine cannot change the results or the life of the other.
resource "google_service_account" "machine" {
  for_each = local.images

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
  machine_members = { for system, account in google_service_account.machine : system => account.member }
}

module "vm" {
  source   = "../../modules/test-vm"
  for_each = var.systems

  name                  = "zirk-test-${each.key}-${var.run_id}"
  zone                  = var.zone
  machine_type          = var.machine_type
  disk_size_gb          = var.disk_size_gb
  image                 = local.images[each.key]
  subnetwork            = module.network.subnetwork
  service_account_email = google_service_account.machine[each.key].email
  labels                = merge(local.labels, { system = each.key, run = var.run_id })
  max_minutes           = var.max_minutes

  metadata = merge(local.startup[each.key], {
    zirk-bucket  = module.results_bucket.name
    zirk-run     = var.run_id
    zirk-minutes = tostring(var.max_minutes)
    zirk-filter  = var.test_filter
    zirk-suite   = file("${local.guest}/suite.sh")
    zirk-nextest = file("${local.guest}/nextest.toml")
  })
}
