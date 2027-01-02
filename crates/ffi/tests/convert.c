/* A program that uses libwkhtmltox the way others do: through the headers of
 * the original.  c_program.rs builds it and runs it.
 *
 *     convert pdf|image HTML OUTPUT [NAME=VALUE]...
 *
 * HTML is a file whose content is given as data, or "" for none.  What
 * wkhtmlto*_get_output has goes to the file OUTPUT.  The other arguments are
 * settings; those that begin with "object." are of the object, the others are
 * global.  The program ends with 0 when the conversion returns 1.
 */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <wkhtmltox/image.h>
#include <wkhtmltox/pdf.h>

static int finished = -1;

static void pdf_error(wkhtmltopdf_converter *c, const char *message) {
	(void)c;
	fprintf(stderr, "Error: %s\n", message);
}

static void image_error(wkhtmltoimage_converter *c, const char *message) {
	(void)c;
	fprintf(stderr, "Error: %s\n", message);
}

static void pdf_warning(wkhtmltopdf_converter *c, const char *message) {
	(void)c;
	fprintf(stderr, "Warning: %s\n", message);
}

static void pdf_finished(wkhtmltopdf_converter *c, const int ok) {
	(void)c;
	finished = ok;
}

static void image_warning(wkhtmltoimage_converter *c, const char *message) {
	(void)c;
	fprintf(stderr, "Warning: %s\n", message);
}

static void image_finished(wkhtmltoimage_converter *c, const int ok) {
	(void)c;
	finished = ok;
}

static void check(int ok, const char *what) {
	if (!ok) {
		fprintf(stderr, "%s failed\n", what);
		exit(2);
	}
}

static char *read_file(const char *path) {
	static char content[65536];
	FILE *file = fopen(path, "rb");
	check(file != NULL, path);
	content[fread(content, 1, sizeof content - 1, file)] = 0;
	fclose(file);
	return content;
}

static void write_file(const char *path, const unsigned char *data, long size) {
	FILE *file = fopen(path, "wb");
	check(file != NULL, path);
	check(size >= 0 && fwrite(data, 1, size, file) == (size_t)size, path);
	fclose(file);
}

/* Cut NAME=VALUE in two, and give the value. */
static char *split(char *setting) {
	char *value = strchr(setting, '=');
	check(value != NULL, setting);
	*value = 0;
	return value + 1;
}

static int convert_pdf(const char *html, const char *output, char **settings) {
	const unsigned char *data = NULL;
	wkhtmltopdf_global_settings *global;
	wkhtmltopdf_object_settings *object;
	wkhtmltopdf_converter *c;
	long size;
	int ok;

	check(wkhtmltopdf_init(0), "wkhtmltopdf_init");
	global = wkhtmltopdf_create_global_settings();
	object = wkhtmltopdf_create_object_settings();
	for (; *settings; ++settings) {
		char *value = split(*settings);
		if (strncmp(*settings, "object.", 7) == 0)
			check(wkhtmltopdf_set_object_setting(object, *settings + 7, value), *settings);
		else
			check(wkhtmltopdf_set_global_setting(global, *settings, value), *settings);
	}
	c = wkhtmltopdf_create_converter(global);
	wkhtmltopdf_set_error_callback(c, pdf_error);
	wkhtmltopdf_set_warning_callback(c, pdf_warning);
	wkhtmltopdf_set_finished_callback(c, pdf_finished);
	wkhtmltopdf_add_object(c, object, html);
	ok = wkhtmltopdf_convert(c);
	fprintf(stderr, "HTTP error code: %d\n", wkhtmltopdf_http_error_code(c));
	size = wkhtmltopdf_get_output(c, &data);
	write_file(output, data, size);
	wkhtmltopdf_destroy_converter(c);
	check(wkhtmltopdf_deinit(), "wkhtmltopdf_deinit");
	return ok;
}

static int convert_image(const char *html, const char *output, char **settings) {
	const unsigned char *data = NULL;
	wkhtmltoimage_global_settings *global;
	wkhtmltoimage_converter *c;
	long size;
	int ok;

	check(wkhtmltoimage_init(0), "wkhtmltoimage_init");
	global = wkhtmltoimage_create_global_settings();
	for (; *settings; ++settings) {
		char *value = split(*settings);
		check(wkhtmltoimage_set_global_setting(global, *settings, value), *settings);
	}
	c = wkhtmltoimage_create_converter(global, html);
	wkhtmltoimage_set_error_callback(c, image_error);
	wkhtmltoimage_set_warning_callback(c, image_warning);
	wkhtmltoimage_set_finished_callback(c, image_finished);
	ok = wkhtmltoimage_convert(c);
	fprintf(stderr, "HTTP error code: %d\n", wkhtmltoimage_http_error_code(c));
	size = wkhtmltoimage_get_output(c, &data);
	write_file(output, data, size);
	wkhtmltoimage_destroy_converter(c);
	check(wkhtmltoimage_deinit(), "wkhtmltoimage_deinit");
	return ok;
}

int main(int argc, char **argv) {
	const char *html;
	int ok;

	check(argc >= 4, "reading the arguments");
	html = *argv[2] ? read_file(argv[2]) : NULL;
	if (strcmp(argv[1], "pdf") == 0)
		ok = convert_pdf(html, argv[3], argv + 4);
	else
		ok = convert_image(html, argv[3], argv + 4);
	check(finished == ok, "the finished callback");
	return ok ? 0 : 1;
}
