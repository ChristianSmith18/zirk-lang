output "bucket" {
  value = module.results_bucket.name
}

output "machines" {
  value = [for system in var.systems : "xotl-test-${system}-${var.run_id}"]
}
