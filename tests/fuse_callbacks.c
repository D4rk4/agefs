/* Only the coverage executable gets this entry point. The package uses
 * host/fuse.c directly. Exercise invalid requests filtered out by the kernel. */
#define main mount_main
#include "../host/fuse.c"
#undef main
#include <assert.h>

static void probe(char *image) {
    char *args[]={"agefs-fuse","","unused","--invalid",NULL};
    assert(mount_main(1,args)==2);
    assert(mount_main(4,args)==2);
    assert(mount_main(3,args)==1);
    assert(age_open(image,0,0,&session)==0);
    struct fuse_file_info fi={0};
    struct stat attr;
    struct timespec times[2]={{0,0},{0,UTIME_OMIT}};
    assert(af_open("/missing",&fi)==-ENOENT);
    assert(af_open("/",&fi)==-EISDIR);
    assert(af_list("/",NULL,NULL,-1,NULL,0)==-EINVAL);
    assert(af_read("/",NULL,0,-1,NULL)==-EINVAL);
    assert(af_write("/",NULL,0,-1,NULL)==-EINVAL);
    assert(af_truncate("/",-1,NULL)==-EINVAL);
    assert(af_rename("/a","/b",RENAME_EXCHANGE)==-EOPNOTSUPP);
    assert(af_chown("/",getuid(),getgid(),NULL)==0);
    assert(af_times("/",times,NULL)==0);
    times[1]=(struct timespec){INT64_MAX,0};
    assert(af_times("/",times,NULL)==-EOVERFLOW);
    times[1]=(struct timespec){0,UTIME_NOW};
    assert(af_times("/",times,NULL)==0);
    times[1]=(struct timespec){-1,999999999};
    assert(af_times("/",times,NULL)==0);
    assert(af_attr("/",&attr,NULL)==0);
    assert(attr.st_mtim.tv_sec==-1 && attr.st_mtim.tv_nsec==999999999);
    age_close(session);
}
int main(int argc,char **argv) {
    if (argc==3 && !strcmp(argv[1],"--probe")) {
        probe(argv[2]);
        return 0;
    }
    return mount_main(argc,argv);
}
