output "bucket" {
  value = module.results_bucket.name
}

output "machines" {
  value = [for system in var.systems : "zirk-test-${system}-${var.run_id}"]
}
